//! `Character.digit(char, int radix)`.
//!
//! `Integer.parseInt` reads its digits with this, and it knows more than ASCII: every Unicode decimal digit in
//! the basic plane counts, so `Integer.parseInt("١٢٣", 10)` is 123, and the fullwidth letters
//! count above radix 10. The table below is those ranges, read out of the JDK itself (OpenJDK 27) rather than
//! guessed; each range runs over consecutive code units whose value rises by one.

/// `(first, last, value of first)` for every UTF-16 code unit that has a digit value below 36.
#[rustfmt::skip]
static DIGIT_RANGES: &[(u16, u16, u8)] = &[
    (0x0030, 0x0039, 0),
    (0x0041, 0x005a, 10),
    (0x0061, 0x007a, 10),
    (0x0660, 0x0669, 0),
    (0x06f0, 0x06f9, 0),
    (0x07c0, 0x07c9, 0),
    (0x0966, 0x096f, 0),
    (0x09e6, 0x09ef, 0),
    (0x0a66, 0x0a6f, 0),
    (0x0ae6, 0x0aef, 0),
    (0x0b66, 0x0b6f, 0),
    (0x0be6, 0x0bef, 0),
    (0x0c66, 0x0c6f, 0),
    (0x0ce6, 0x0cef, 0),
    (0x0d66, 0x0d6f, 0),
    (0x0de6, 0x0def, 0),
    (0x0e50, 0x0e59, 0),
    (0x0ed0, 0x0ed9, 0),
    (0x0f20, 0x0f29, 0),
    (0x1040, 0x1049, 0),
    (0x1090, 0x1099, 0),
    (0x17e0, 0x17e9, 0),
    (0x1810, 0x1819, 0),
    (0x1946, 0x194f, 0),
    (0x19d0, 0x19d9, 0),
    (0x1a80, 0x1a89, 0),
    (0x1a90, 0x1a99, 0),
    (0x1b50, 0x1b59, 0),
    (0x1bb0, 0x1bb9, 0),
    (0x1c40, 0x1c49, 0),
    (0x1c50, 0x1c59, 0),
    (0xa620, 0xa629, 0),
    (0xa8d0, 0xa8d9, 0),
    (0xa900, 0xa909, 0),
    (0xa9d0, 0xa9d9, 0),
    (0xa9f0, 0xa9f9, 0),
    (0xaa50, 0xaa59, 0),
    (0xabf0, 0xabf9, 0),
    (0xff10, 0xff19, 0),
    (0xff21, 0xff3a, 10),
    (0xff41, 0xff5a, 10),
];

/// `Character.digit(unit, radix)`, as `Option`: `None` where Java returns -1, which is an unknown unit, a value
/// the radix cannot hold, or a radix outside 2 to 36.
pub fn char_digit(unit: u16, radix: u32) -> Option<u32> {
    if !(2..=36).contains(&radix) {
        return None;
    }
    let value = digit_value(unit)?;
    if value < radix { Some(value) } else { None }
}

/// The digit value of a code unit, whatever the radix.
fn digit_value(unit: u16) -> Option<u32> {
    let mut low = 0usize;
    let mut high = DIGIT_RANGES.len();
    while low < high {
        let mid = (low + high) / 2;
        let (first, last, value) = DIGIT_RANGES[mid];
        if unit < first {
            high = mid;
        } else if unit > last {
            low = mid + 1;
        } else {
            return Some(u32::from(value) + u32::from(unit - first));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // Code points from the Unicode character database, independent of the table's own provenance.
    #[test]
    fn knows_the_digits_unicode_defines() {
        assert_eq!(char_digit(u16::from(b'0'), 10), Some(0));
        assert_eq!(char_digit(u16::from(b'9'), 10), Some(9));
        assert_eq!(char_digit(u16::from(b'a'), 16), Some(10));
        assert_eq!(char_digit(u16::from(b'F'), 16), Some(15));
        assert_eq!(char_digit(u16::from(b'z'), 36), Some(35));
        assert_eq!(char_digit(u16::from(b'z'), 35), None);
        assert_eq!(char_digit(u16::from(b'a'), 10), None);
        assert_eq!(char_digit(u16::from(b'/'), 10), None);
        assert_eq!(char_digit(u16::from(b':'), 10), None);
        assert_eq!(char_digit(u16::from(b'0'), 1), None);
        assert_eq!(char_digit(u16::from(b'0'), 37), None);
        // ARABIC-INDIC DIGIT ZERO .. NINE are U+0660 .. U+0669
        assert_eq!(char_digit(0x0663, 10), Some(3));
        // DEVANAGARI DIGIT ZERO is U+0966
        assert_eq!(char_digit(0x0967, 10), Some(1));
        // FULLWIDTH DIGIT ONE is U+FF11, FULLWIDTH LATIN CAPITAL LETTER F is U+FF26
        assert_eq!(char_digit(0xff11, 10), Some(1));
        assert_eq!(char_digit(0xff26, 16), Some(15));
        // EXTENDED ARABIC-INDIC DIGIT ONE is U+06F1
        assert_eq!(char_digit(0x06f1, 10), Some(1));
        // CIRCLED DIGIT ONE U+2460 is not a decimal digit
        assert_eq!(char_digit(0x2460, 10), None);
    }

    #[test]
    fn ranges_are_sorted_and_disjoint() {
        for pair in DIGIT_RANGES.windows(2) {
            assert!(
                pair[0].1 < pair[1].0,
                "ranges out of order: {:?} then {:?}",
                pair[0],
                pair[1]
            );
        }
        for &(first, last, value) in DIGIT_RANGES {
            assert!(first <= last);
            assert!(u32::from(value) + u32::from(last - first) < 36);
        }
    }
}
