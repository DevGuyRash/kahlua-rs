//! Kahlua2's `StringLib`, ported from `core/src/se/krka/kahlua/stdlib/StringLib.java`.
//!
//! A Kahlua string is a Java `String`, so every index, length, pattern class and format width
//! here counts UTF-16 code units. The pattern engine and `format` are Kahlua's own (its port of
//! `lstrlib` and its hand-written float formatting), not PUC Lua's; where the two differ the
//! comments say so and this port follows Kahlua.

use crate::{Ctx, Error, Lua, NativeFn, Ret, StrRef, Value, ValueType, heap::OUT_OF_MEMORY, number::number_to_string};

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let table = lua.heap_mut().new_table()?;
    // `StringLib.toString` is the bare name, so that is what a stack trace shows.
    let functions: &[(&str, NativeFn)] = &[
        ("sub", sub),
        ("char", string_char),
        ("byte", string_byte),
        ("lower", lower),
        ("upper", upper),
        ("reverse", reverse),
        ("format", format),
        ("find", find),
        ("match", string_match),
        ("gsub", gsub),
    ];
    for &(name, function) in functions {
        lua.register_in(table, name, name, function)?;
    }
    // Upstream registers the table as the string class's entry in `__classmetatables`; the port
    // keeps per-type metatables in the VM, as `CoroutineLib` does here.
    let key = Value::Str(lua.heap_mut().intern("__index")?);
    lua.heap_mut().rawset(table, key, Value::Table(table))?;
    lua.set_type_metatable(ValueType::String, Some(table));
    lua.set_global("string", Value::Table(table))
}

/// A format or pattern longer than this fails with the heap's out-of-memory error. Upstream has no
/// limit: `string.format("%.400f", 1.5)` loops forever there, appending zeros (see
/// `string_buffer_append`), and a ten-digit width exhausts the Java heap.
const MAX_UNITS: usize = 1 << 20;

/// Nested `match` calls. Upstream recurses without a limit and dies with a `StackOverflowError`;
/// the wording is PUC Lua's for its own pattern recursion limit.
const MAX_MATCH_DEPTH: usize = 200;

const MAX_CAPTURES: usize = 32;
const CAP_UNFINISHED: isize = -1;
const CAP_POSITION: isize = -2;

const ESC: u16 = b'%' as u16;
const DOT: u16 = b'.' as u16;
const ZERO: u16 = b'0' as u16;
const NINE: u16 = b'9' as u16;
const SPACE: u16 = b' ' as u16;
const PLUS: u16 = b'+' as u16;
const MINUS: u16 = b'-' as u16;
const DIGITS: &[u8; 16] = b"0123456789abcdef";

/// The syntax of patterns and formats is ASCII, so a unit past Latin-1 can only ever be a literal.
/// Collapsing those onto `0xff` keeps the dispatch on one byte; the literal comparisons below all
/// use the original unit, so the collision with `ÿ` is harmless.
fn ascii(unit: u16) -> u8 {
    u8::try_from(unit).unwrap_or(0xff)
}

/// `StringPointer.getChar`: past the end of the string reads as NUL, which is how Kahlua's patterns
/// find their end.
fn at(units: &[u16], index: usize) -> u16 {
    units.get(index).copied().unwrap_or(0)
}

fn units_of(ctx: &Ctx<'_>, string: StrRef) -> Vec<u16> {
    ctx.vm.heap.string(string).units().collect()
}

/// `KahluaUtil.getStringArg`: a number converts, anything else is an argument error.
fn string_arg(ctx: &mut Ctx<'_>, n: usize, function: &str) -> Result<Vec<u16>, Error> {
    let string = ctx.check_str(n, function)?;
    Ok(units_of(ctx, string))
}

fn push_string(ctx: &mut Ctx<'_>, units: &[u16]) -> Result<(), Error> {
    let string = ctx.heap().intern_units(units)?;
    ctx.push(Value::Str(string))
}

fn one_string(ctx: &mut Ctx<'_>, units: &[u16]) -> Result<Ret, Error> {
    push_string(ctx, units)?;
    Ok(Ret::Values(1))
}

fn require_count(ctx: &Ctx<'_>, n: usize) -> Result<(), Error> {
    if ctx.nargs() < n {
        Err(Error::runtime("not enough arguments"))
    } else {
        Ok(())
    }
}

fn sub(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let s = string_arg(ctx, 1, "sub")?;
    let start = ctx.check_number(2, "sub")?;
    let end = if ctx.nargs() >= 3 {
        ctx.check_number(3, "sub")?
    } else {
        -1.0
    };
    let len = s.len() as i32;
    // Java's `(int)` on a double saturates and sends NaN to zero, as Rust's `as` does.
    let mut istart = start as i32;
    let mut iend = end as i32;
    if istart < 0 {
        istart = len.wrapping_add(istart).wrapping_add(1).max(1);
    } else if istart == 0 {
        istart = 1;
    }
    if iend < 0 {
        iend = iend.wrapping_add(len).wrapping_add(1).max(0);
    } else if iend > len {
        iend = len;
    }
    if istart > iend {
        return one_string(ctx, &[]);
    }
    let text = s[istart as usize - 1..iend as usize].to_vec();
    one_string(ctx, &text)
}

fn string_char(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let mut text = Vec::with_capacity(ctx.nargs());
    for n in 1..=ctx.nargs() {
        // `Double.intValue()` then a `(char)` narrowing: the low sixteen bits of a saturating cast.
        text.push(ctx.check_number(n, "char")? as i32 as u16);
    }
    one_string(ctx, &text)
}

fn string_byte(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let s = string_arg(ctx, 1, "byte")?;
    let mut i = ctx.opt_number(2).map_or(1, |value| value as i32);
    let mut j = ctx.opt_number(3).map_or(i, |value| value as i32);
    let len = s.len() as i32;
    if i < 0 {
        i = i.wrapping_add(len).wrapping_add(1);
    }
    if i <= 0 {
        i = 1;
    }
    if j < 0 {
        j = j.wrapping_add(len).wrapping_add(1);
    } else if j > len {
        j = len;
    }
    let count = 1i32.wrapping_add(j).wrapping_sub(i);
    if count <= 0 {
        return Ok(Ret::Values(0));
    }
    let from = i as usize - 1;
    for unit in &s[from..from + count as usize] {
        ctx.push(Value::Number(f64::from(*unit)))?;
    }
    Ok(Ret::Values(count as usize))
}

fn lower(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let s = string_arg(ctx, 1, "lower")?;
    let text = map_case(&s, false);
    one_string(ctx, &text)
}

fn upper(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let s = string_arg(ctx, 1, "upper")?;
    let text = map_case(&s, true);
    one_string(ctx, &text)
}

/// `String.toLowerCase()` / `String.toUpperCase()`: the full Unicode mappings, so `ß` upper-cases to
/// `SS` and the length can change. Upstream uses the default locale; this port is locale
/// independent, like Java's `Locale.ROOT`, because the architecture asks for the same answer on
/// every machine. Unpaired surrogates pass through and break the mapping's context.
fn map_case(units: &[u16], to_upper: bool) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<u16>| {
        let mapped = if to_upper {
            run.to_uppercase()
        } else {
            run.to_lowercase()
        };
        out.extend(mapped.encode_utf16());
        run.clear();
    };
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(c) => run.push(c),
            Err(unpaired) => {
                flush(&mut run, &mut out);
                out.push(unpaired.unpaired_surrogate());
            }
        }
    }
    flush(&mut run, &mut out);
    out
}

fn reverse(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let s = string_arg(ctx, 1, "reverse")?;
    let mut text = s;
    text.reverse();
    // `StringBuffer.reverse` puts every valid surrogate pair back in order afterwards.
    if text.iter().any(|&unit| (0xd800..0xe000).contains(&unit)) {
        for i in 0..text.len().saturating_sub(1) {
            let (low, high) = (text[i], text[i + 1]);
            if (0xdc00..0xe000).contains(&low) && (0xd800..0xdc00).contains(&high) {
                text.swap(i, i + 1);
            }
        }
    }
    one_string(ctx, &text)
}

// ---------------------------------------------------------------------------------------------
// Character classes
// ---------------------------------------------------------------------------------------------

/// `Character.isDigit(char)` is true for general category Nd. Every Nd block in the basic
/// multilingual plane is ten consecutive code points; these are their first code points, read from
/// the Unicode character database (`unicodedata`, 16.0.0). A code unit outside the plane is half of
/// a surrogate pair, which Java never counts as a digit.
const DIGIT_BLOCKS: [u16; 37] = [
    0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66, 0x0ce6, 0x0d66, 0x0de6,
    0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40,
    0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0, 0xff10,
];

fn is_digit(c: u16) -> bool {
    DIGIT_BLOCKS.iter().any(|&start| c.wrapping_sub(start) < 10)
}

/// `Character.isLowerCase` / `isUpperCase`: the Unicode Lowercase and Uppercase properties, which
/// `char::is_lowercase` and `char::is_uppercase` also implement. A surrogate code unit is neither.
fn is_lower_case(c: u16) -> bool {
    char::from_u32(u32::from(c)).is_some_and(char::is_lowercase)
}

fn is_upper_case(c: u16) -> bool {
    char::from_u32(u32::from(c)).is_some_and(char::is_uppercase)
}

fn is_punct(c: u16) -> bool {
    (0x21..=0x2f).contains(&c) || (0x3a..=0x40).contains(&c) || (0x5b..=0x60).contains(&c) || (0x7b..=0x7e).contains(&c)
}

fn is_space(c: u16) -> bool {
    (0x09..=0x0d).contains(&c) || c == 0x20
}

fn is_control(c: u16) -> bool {
    c <= 0x1f || c == 0x7f
}

fn is_hex(c: u16) -> bool {
    (ZERO..=NINE).contains(&c) || (0x61..=0x66).contains(&c) || (0x41..=0x46).contains(&c)
}

/// `Character.toLowerCase` of a class letter. Only ASCII letters can reach the switch below: no
/// other code point's simple lower-case mapping is one of `acdlpsuwxz`.
fn lower_class(c: u16) -> u16 {
    if (0x41..=0x5a).contains(&c) { c + 32 } else { c }
}

fn match_class(class_id: u16, c: u16) -> bool {
    let lowered = lower_class(class_id);
    let result = match ascii(lowered) {
        b'a' => is_lower_case(c) || is_upper_case(c),
        b'c' => is_control(c),
        b'd' => is_digit(c),
        b'l' => is_lower_case(c),
        b'p' => is_punct(c),
        b's' => is_space(c),
        b'u' => is_upper_case(c),
        b'w' => is_lower_case(c) || is_upper_case(c) || is_digit(c),
        b'x' => is_hex(c),
        b'z' => c == 0,
        _ => return class_id == c,
    };
    (lowered == class_id) == result
}

// ---------------------------------------------------------------------------------------------
// The pattern engine
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Capture {
    init: usize,
    len: isize,
}

/// What one capture holds: a slice of the source or, for `()`, a position.
enum Captured {
    Slice(usize, usize),
    Position(usize),
}

/// `StringLib.MatchState`. Source and pattern positions are indices, as `StringPointer` holds them;
/// `end` is `endIndex`, which is always the source's length.
struct Matcher<'a> {
    src: &'a [u16],
    pat: &'a [u16],
    end: usize,
    captures: [Capture; MAX_CAPTURES],
    level: usize,
    depth: usize,
}

impl<'a> Matcher<'a> {
    fn new(src: &'a [u16], pat: &'a [u16]) -> Self {
        Self {
            src,
            pat,
            end: src.len(),
            captures: [Capture { init: 0, len: 0 }; MAX_CAPTURES],
            level: 0,
            depth: 0,
        }
    }

    /// `MatchState.getCapture`: `None` when the capture was never opened.
    fn capture(&self, index: usize) -> Result<Option<Captured>, Error> {
        if index >= self.level {
            return Ok(None);
        }
        let capture = self.captures[index];
        match capture.len {
            CAP_POSITION => Ok(Some(Captured::Position(capture.init + 1))),
            // Upstream takes a substring of negative length here and throws a Java exception.
            CAP_UNFINISHED => Err(Error::runtime("unfinished capture")),
            len => Ok(Some(Captured::Slice(capture.init, capture.init + len as usize))),
        }
    }

    fn do_match(&mut self, s: usize, p: usize) -> Result<Option<usize>, Error> {
        if self.depth == MAX_MATCH_DEPTH {
            return Err(Error::runtime("pattern too complex"));
        }
        self.depth += 1;
        let result = self.match_at(s, p);
        self.depth -= 1;
        result
    }

    fn match_at(&mut self, mut s: usize, mut p: usize) -> Result<Option<usize>, Error> {
        loop {
            // Every arm that is not a pattern item returns or continues, as Kahlua's `isDefault`
            // and `isContinue` flags arrange.
            match ascii(at(self.pat, p)) {
                b'(' => {
                    return if ascii(at(self.pat, p + 1)) == b')' {
                        self.start_capture(s, p + 2, CAP_POSITION)
                    } else {
                        self.start_capture(s, p + 1, CAP_UNFINISHED)
                    };
                }
                b')' => return self.end_capture(s, p + 1),
                b'%' if ascii(at(self.pat, p + 1)) == b'b' => {
                    match self.match_balance(s, p + 2)? {
                        Some(next) => s = next,
                        None => return Ok(None),
                    }
                    p += 4;
                    continue;
                }
                b'%' if ascii(at(self.pat, p + 1)) == b'f' => {
                    p += 2;
                    if ascii(at(self.pat, p)) != b'[' {
                        // The literal wording, two per cents and all, as Java spells it.
                        return Err(Error::runtime("missing '[' after '%%f' in pattern"));
                    }
                    let ep = self.class_end(p)?;
                    let previous = if s == 0 { 0 } else { self.src[s - 1] };
                    if self.match_bracket_class(previous, p, ep - 1)
                        || !self.match_bracket_class(at(self.src, s), p, ep - 1)
                    {
                        return Ok(None);
                    }
                    p = ep;
                    continue;
                }
                b'%' if is_digit(at(self.pat, p + 1)) => {
                    match self.match_capture(s, at(self.pat, p + 1))? {
                        Some(next) => s = next,
                        None => return Ok(None),
                    }
                    p += 2;
                    continue;
                }
                0 => return Ok(Some(s)),
                b'$' if at(self.pat, p + 1) == 0 => {
                    return Ok(if s == self.end { Some(s) } else { None });
                }
                _ => {}
            }

            let ep = self.class_end(p)?;
            let matched = s < self.end && self.single_match(at(self.src, s), p, ep);
            match ascii(at(self.pat, ep)) {
                b'?' => {
                    if matched {
                        if let Some(result) = self.do_match(s + 1, ep + 1)? {
                            return Ok(Some(result));
                        }
                    }
                    p = ep + 1;
                    continue;
                }
                b'*' => return self.max_expand(s, p, ep),
                b'+' => {
                    return if matched {
                        self.max_expand(s + 1, p, ep)
                    } else {
                        Ok(None)
                    };
                }
                b'-' => return self.min_expand(s, p, ep),
                _ => {
                    if !matched {
                        return Ok(None);
                    }
                    s += 1;
                    p = ep;
                }
            }
        }
    }

    fn start_capture(&mut self, s: usize, p: usize, what: isize) -> Result<Option<usize>, Error> {
        let level = self.level;
        if level >= MAX_CAPTURES {
            return Err(Error::runtime("too many captures"));
        }
        self.captures[level] = Capture { init: s, len: what };
        self.level = level + 1;
        let result = self.do_match(s, p)?;
        if result.is_none() {
            self.level -= 1;
        }
        Ok(result)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> Result<Option<usize>, Error> {
        let level = self.capture_to_close()?;
        self.captures[level].len = (s - self.captures[level].init) as isize;
        let result = self.do_match(s, p)?;
        if result.is_none() {
            self.captures[level].len = CAP_UNFINISHED;
        }
        Ok(result)
    }

    fn capture_to_close(&self) -> Result<usize, Error> {
        (0..self.level)
            .rev()
            .find(|&level| self.captures[level].len == CAP_UNFINISHED)
            .ok_or_else(|| Error::runtime("invalid pattern capture"))
    }

    /// `matchCapture`. Kahlua's `checkCapture` passes the test to `luaAssert` without negating it,
    /// so it is PUC Lua's condition inverted: every usable back reference raises "invalid capture
    /// index", and the ones PUC Lua rejects fall through. Upstream then reads past the end of the
    /// capture array or dereferences a capture it never set; both are Java exceptions, reported
    /// here as the same error.
    fn match_capture(&self, s: usize, class_id: u16) -> Result<Option<usize>, Error> {
        let index = i64::from(class_id) - i64::from(b'1');
        let usable = index >= 0 && (index as usize) < self.level && self.captures[index as usize].len != CAP_UNFINISHED;
        if usable || index < 0 || index as usize >= self.level {
            return Err(Error::runtime("invalid capture index"));
        }
        let capture = self.captures[index as usize];
        // `ms.endIndex - s.length()` is `s` itself, since `endIndex` is the source's length.
        if (s as isize) < capture.len {
            return Ok(None);
        }
        let same = (0..capture.len).all(|i| at(self.src, capture.init + i as usize) == at(self.src, s + i as usize));
        if !same {
            return Ok(None);
        }
        let next = s as isize + capture.len;
        if next < 0 {
            return Err(Error::runtime("invalid capture index"));
        }
        Ok(Some(next as usize))
    }

    fn match_balance(&mut self, s: usize, p: usize) -> Result<Option<usize>, Error> {
        if at(self.pat, p) == 0 || at(self.pat, p + 1) == 0 {
            return Err(Error::runtime("unbalanced pattern"));
        }
        let (open, close) = (at(self.pat, p), at(self.pat, p + 1));
        if at(self.src, s) != open {
            return Ok(None);
        }
        let mut count = 1;
        let mut i = s;
        loop {
            i += 1;
            if i >= self.end {
                return Ok(None);
            }
            let c = at(self.src, i);
            if c == close {
                count -= 1;
                if count == 0 {
                    return Ok(Some(i + 1));
                }
            } else if c == open {
                count += 1;
            }
        }
    }

    fn class_end(&self, pp: usize) -> Result<usize, Error> {
        let mut p = pp + 1;
        match ascii(at(self.pat, pp)) {
            b'%' => {
                if at(self.pat, p) == 0 {
                    return Err(Error::runtime("malformed pattern (ends with '%')"));
                }
                Ok(p + 1)
            }
            b'[' => {
                if ascii(at(self.pat, p)) == b'^' {
                    p += 1;
                }
                loop {
                    if at(self.pat, p) == 0 {
                        return Err(Error::runtime("malformed pattern (missing ']')"));
                    }
                    let c = at(self.pat, p);
                    p += 1;
                    if c == ESC && at(self.pat, p) != 0 {
                        p += 1;
                    }
                    if ascii(at(self.pat, p)) == b']' {
                        break;
                    }
                }
                Ok(p + 1)
            }
            _ => Ok(p),
        }
    }

    fn single_match(&self, c: u16, p: usize, ep: usize) -> bool {
        match ascii(at(self.pat, p)) {
            b'.' => true,
            b'%' => match_class(at(self.pat, p + 1), c),
            b'[' => self.match_bracket_class(c, p, ep - 1),
            _ => at(self.pat, p) == c,
        }
    }

    fn match_bracket_class(&self, c: u16, pp: usize, ec: usize) -> bool {
        let mut p = pp;
        let mut sig = true;
        if ascii(at(self.pat, p + 1)) == b'^' {
            sig = false;
            p += 1;
        }
        loop {
            p += 1;
            if p >= ec {
                return !sig;
            }
            if at(self.pat, p) == ESC {
                p += 1;
                if match_class(at(self.pat, p), c) {
                    return sig;
                }
            } else if ascii(at(self.pat, p + 1)) == b'-' && p + 2 < ec {
                p += 2;
                if at(self.pat, p - 2) <= c && c <= at(self.pat, p) {
                    return sig;
                }
            } else if at(self.pat, p) == c {
                return sig;
            }
        }
    }

    fn min_expand(&mut self, s: usize, p: usize, ep: usize) -> Result<Option<usize>, Error> {
        let mut s = s;
        loop {
            if let Some(result) = self.do_match(s, ep + 1)? {
                return Ok(Some(result));
            }
            if s < self.end && self.single_match(at(self.src, s), p, ep) {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> Result<Option<usize>, Error> {
        let mut count = 0;
        while s + count < self.end && self.single_match(at(self.src, s + count), p, ep) {
            count += 1;
        }
        loop {
            if let Some(result) = self.do_match(s + count, ep + 1)? {
                return Ok(Some(result));
            }
            if count == 0 {
                return Ok(None);
            }
            count -= 1;
        }
    }
}

fn is_special(c: u16) -> bool {
    matches!(
        ascii(c),
        b'^' | b'$' | b'*' | b'+' | b'?' | b'.' | b'(' | b'[' | b'%' | b'-'
    )
}

fn no_special_chars(pattern: &[u16]) -> bool {
    !pattern.iter().copied().any(is_special)
}

/// `String.indexOf(String, int)`, on units.
fn index_of(source: &[u16], target: &[u16], from: usize) -> Option<usize> {
    if from >= source.len() {
        return if target.is_empty() { Some(source.len()) } else { None };
    }
    if target.is_empty() {
        return Some(from);
    }
    let last = source.len().checked_sub(target.len())?;
    (from..=last).find(|&i| &source[i..i + target.len()] == target)
}

fn push_one_capture(
    ctx: &mut Ctx<'_>,
    matcher: &Matcher<'_>,
    index: usize,
    whole: Option<(usize, usize)>,
) -> Result<(), Error> {
    // Upstream pushes the whole match for capture zero when the pattern had no captures.
    let slice = match matcher.capture(index)? {
        Some(Captured::Position(position)) => return ctx.push(Value::Number(position as f64)),
        Some(Captured::Slice(start, end)) => (start, end),
        None => match whole.filter(|_| index == 0) {
            Some(whole) => whole,
            None => return Err(Error::runtime("invalid capture index")),
        },
    };
    let text = matcher.src[slice.0..slice.1].to_vec();
    push_string(ctx, &text)
}

fn push_captures(ctx: &mut Ctx<'_>, matcher: &Matcher<'_>, whole: Option<(usize, usize)>) -> Result<usize, Error> {
    let levels = if matcher.level == 0 && whole.is_some() {
        1
    } else {
        matcher.level
    };
    if levels > MAX_CAPTURES {
        return Err(Error::runtime("too many captures"));
    }
    for index in 0..levels {
        push_one_capture(ctx, matcher, index, whole)?;
    }
    Ok(levels)
}

fn find(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    find_aux(ctx, true)
}

fn string_match(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    find_aux(ctx, false)
}

fn find_aux(ctx: &mut Ctx<'_>, find: bool) -> Result<Ret, Error> {
    let name = if find { "find" } else { "match" };
    let source = string_arg(ctx, 1, name)?;
    let pattern = string_arg(ctx, 2, name)?;
    let start = ctx.opt_number(3);
    let plain = ctx.arg(4).truthy();
    let len = source.len() as i32;
    // Kahlua counts a negative start back from the end without the usual `+ 1`.
    let mut init = start.map_or(0, |value| (value as i32).wrapping_sub(1));
    if init < 0 {
        init = init.wrapping_add(len).max(0);
    } else if init > len {
        init = len;
    }
    let init = init as usize;

    if find && (plain || no_special_chars(&pattern)) {
        if let Some(position) = index_of(&source, &pattern, init) {
            ctx.push(Value::Number((position + 1) as f64))?;
            ctx.push(Value::Number((position + pattern.len()) as f64))?;
            return Ok(Ret::Values(2));
        }
    } else {
        let anchor = ascii(at(&pattern, 0)) == b'^';
        let p = usize::from(anchor);
        let mut matcher = Matcher::new(&source, &pattern);
        let mut s = init;
        loop {
            matcher.level = 0;
            if let Some(end) = matcher.do_match(s, p)? {
                return if find {
                    ctx.push(Value::Number((s + 1) as f64))?;
                    ctx.push(Value::Number(end as f64))?;
                    let count = push_captures(ctx, &matcher, None)?;
                    Ok(Ret::Values(2 + count))
                } else {
                    let count = push_captures(ctx, &matcher, Some((s, end)))?;
                    Ok(Ret::Values(count))
                };
            }
            let previous = s;
            s += 1;
            if previous >= matcher.end || anchor {
                break;
            }
        }
    }
    ctx.push(Value::Nil)?;
    Ok(Ret::Values(1))
}

fn gsub(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let source = string_arg(ctx, 1, "gsub")?;
    let pattern = string_arg(ctx, 2, "gsub")?;
    let replacement = ctx.require_arg(3, "gsub")?;
    // A string or number replacement is expanded here; a table or function is consulted per match.
    let template = ctx.vm.raw_string(replacement)?.map(|text| units_of(ctx, text));
    if template.is_none() && !matches!(replacement, Value::Function(_) | Value::Table(_)) {
        return Err(Error::runtime(format!(
            "string/function/table expected, got {}",
            ctx.vm.java_string(replacement, false)
        )));
    }
    let limit = ctx.opt_number(4).map_or(i32::MAX, |value| value as i32);
    let anchor = ascii(at(&pattern, 0)) == b'^';
    let p = usize::from(anchor);

    let mut matcher = Matcher::new(&source, &pattern);
    let mut result: Vec<u16> = Vec::new();
    let mut count = 0;
    let mut s = 0;
    while count < limit {
        matcher.level = 0;
        let end = matcher.do_match(s, p)?;
        if let Some(end) = end {
            count += 1;
            add_value(ctx, &matcher, replacement, template.as_deref(), &mut result, s, end)?;
        }
        match end {
            Some(end) if end > s => s = end,
            _ if s < matcher.end => {
                result.push(source[s]);
                s += 1;
            }
            _ => break,
        }
        if anchor {
            break;
        }
    }
    result.extend_from_slice(&source[s..]);
    push_string(ctx, &result)?;
    ctx.push(Value::Number(f64::from(count)))?;
    Ok(Ret::Values(2))
}

fn add_value(
    ctx: &mut Ctx<'_>,
    matcher: &Matcher<'_>,
    replacement: Value,
    template: Option<&[u16]>,
    result: &mut Vec<u16>,
    s: usize,
    end: usize,
) -> Result<(), Error> {
    if let Some(template) = template {
        return add_string(matcher, template, result, s, end);
    }
    let matched = match matcher.capture(0)? {
        Some(Captured::Position(position)) => number_to_string(position as f64).encode_utf16().collect(),
        Some(Captured::Slice(start, stop)) => matcher.src[start..stop].to_vec(),
        None => matcher.src[s..end].to_vec(),
    };
    let key = Value::Str(ctx.heap().intern_units(&matched)?);
    let value = match replacement {
        Value::Table(table) => ctx.heap().rawget(table, key),
        // A call can collect, so `key` is interned again below rather than kept across it.
        function => ctx.call(function, &[key])?.first().copied().unwrap_or(Value::Nil),
    };
    let value = if value.is_nil() {
        Value::Str(ctx.heap().intern_units(&matched)?)
    } else {
        value
    };
    match ctx.vm.raw_string(value)? {
        Some(text) => result.extend(ctx.vm.heap.string(text).units()),
        // `StringBuffer.append(null)`: anything that is not a string or a number lands as "null".
        None => result.extend("null".encode_utf16()),
    }
    Ok(())
}

fn add_string(
    matcher: &Matcher<'_>,
    template: &[u16],
    result: &mut Vec<u16>,
    s: usize,
    end: usize,
) -> Result<(), Error> {
    let mut i = 0;
    while i < template.len() {
        let c = at(template, i);
        if c != ESC {
            result.push(c);
            i += 1;
            continue;
        }
        i += 1;
        let c = at(template, i);
        if !is_digit(c) {
            // A trailing per cent reads the NUL past the end of the template, as upstream does.
            result.push(c);
        } else if c == ZERO {
            result.extend_from_slice(&matcher.src[s..end]);
        } else {
            let index = usize::try_from(i64::from(c) - i64::from(b'1')).unwrap_or(usize::MAX);
            match matcher.capture(index)? {
                Some(Captured::Position(position)) => result.extend(number_to_string(position as f64).encode_utf16()),
                Some(Captured::Slice(start, stop)) => result.extend_from_slice(&matcher.src[start..stop]),
                None => return Err(Error::runtime("invalid capture index")),
            }
        }
        i += 1;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// format
// ---------------------------------------------------------------------------------------------

/// `KahluaUtil.isNegative`: `Double.doubleToLongBits` collapses every NaN onto one positive
/// pattern, so a NaN is never negative here however its sign bit is set.
fn is_negative(x: f64) -> bool {
    !x.is_nan() && x.is_sign_negative()
}

/// `KahluaUtil.round`: half away from zero, with ties to even.
fn round(x: f64) -> f64 {
    if x < 0.0 {
        return -round(-x);
    }
    let shifted = x + 0.5;
    let floored = shifted.floor();
    if floored == shifted {
        floored - ((floored as i64) & 1) as f64
    } else {
        floored
    }
}

/// `KahluaUtil.ipow`, with Java's silent overflow.
fn ipow(base: i64, exponent: i32) -> i64 {
    if exponent <= 0 {
        return 1;
    }
    let mut base = base;
    let mut exponent = exponent;
    let mut result = if exponent & 1 != 0 { base } else { 1 };
    exponent >>= 1;
    while exponent != 0 {
        base = base.wrapping_mul(base);
        if exponent & 1 != 0 {
            result = result.wrapping_mul(base);
        }
        exponent >>= 1;
    }
    result
}

fn round_to_precision(x: f64, precision: i32) -> f64 {
    let offset = ipow(10, precision) as f64;
    round(x * offset) / offset
}

fn round_to_significant_numbers(x: f64, precision: i32) -> f64 {
    if x == 0.0 {
        return 0.0;
    }
    if x < 0.0 {
        return -round_to_significant_numbers(-x, precision);
    }
    let lower = ipow(10, precision - 1) as f64;
    let upper = lower * 10.0;
    let mut multiplier = 1.0;
    // Upstream has no escape from either loop: for a value below about 1e-303 the multiplier
    // reaches infinity and the second loop never ends.
    while multiplier * x < lower {
        let next = multiplier * 10.0;
        if !next.is_finite() {
            break;
        }
        multiplier = next;
    }
    while multiplier * x >= upper {
        let next = multiplier / 10.0;
        if next == 0.0 {
            break;
        }
        multiplier = next;
    }
    round(x * multiplier) / multiplier
}

/// `StringLib.extend`, which is `StringBuffer.setLength` and a fill: a negative width truncates, and
/// a width that leaves nothing at all is upstream's `StringIndexOutOfBoundsException`.
fn extend(buffer: &mut Vec<u16>, extra: i32, pad: u16) -> Result<(), Error> {
    let target = buffer.len() as i64 + i64::from(extra);
    if target > MAX_UNITS as i64 || target < 0 {
        return Err(Error::runtime(OUT_OF_MEMORY));
    }
    let target = target as usize;
    if target <= buffer.len() {
        buffer.truncate(target);
    } else {
        buffer.resize(target, pad);
    }
    Ok(())
}

/// `StringLib.stringBufferAppend`: the digits of a non-negative value in `base`, least significant
/// first and then reversed in place.
fn append_digits(buffer: &mut Vec<u16>, value: f64, base: i32, print_zero: bool, min_digits: i32) -> Result<(), Error> {
    let start = buffer.len();
    let mut value = value;
    let mut min_digits = min_digits;
    let base_value = f64::from(base);
    while value > 0.0 || min_digits > 0 {
        if buffer.len() >= MAX_UNITS {
            return Err(Error::runtime(OUT_OF_MEMORY));
        }
        let next = (value / base_value).floor();
        // A value that is not finite leaves upstream appending zeros for ever.
        let digit = (value - next * base_value) as i64;
        buffer.push(u16::from(DIGITS[digit.clamp(0, 15) as usize]));
        value = next;
        min_digits -= 1;
    }
    if buffer.len() == start && print_zero {
        buffer.push(ZERO);
    } else {
        buffer[start..].reverse();
    }
    Ok(())
}

/// `StringLib.appendPrecisionNumber`, for non-negative numbers.
fn append_precision_number(
    buffer: &mut Vec<u16>,
    number: f64,
    precision: i32,
    require_period: bool,
) -> Result<(), Error> {
    let number = round_to_precision(number, precision);
    let integral = number.floor();
    let mut fraction = number - integral;
    for _ in 0..precision {
        if !fraction.is_finite() {
            break;
        }
        fraction *= 10.0;
    }
    fraction = round(integral + fraction) - integral;
    append_digits(buffer, integral, 10, true, 0)?;
    if require_period || precision > 0 {
        buffer.push(DOT);
    }
    append_digits(buffer, fraction, 10, false, precision)
}

/// `StringLib.appendSignificantNumber`, for non-negative numbers.
fn append_significant_number(
    buffer: &mut Vec<u16>,
    number: f64,
    significant_decimals: i32,
    include_trailing_zeros: bool,
) -> Result<(), Error> {
    let mut significant_decimals = significant_decimals;
    let integral = number.floor();
    append_digits(buffer, integral, 10, true, 0)?;

    let mut fraction = round_to_significant_numbers(number - integral, significant_decimals);
    let has_not_started = integral == 0.0 && fraction != 0.0;
    let mut zero_padding_before = 0;
    let mut scan_length = significant_decimals;
    let mut scanned = 0;
    while scanned < scan_length {
        fraction *= 10.0;
        if fraction.floor() == 0.0 && fraction != 0.0 {
            zero_padding_before += 1;
            if has_not_started {
                scan_length += 1;
            }
        }
        scanned += 1;
    }
    fraction = round(fraction);

    if !include_trailing_zeros {
        while fraction > 0.0 && (fraction % 10.0) == 0.0 {
            fraction /= 10.0;
            significant_decimals -= 1;
        }
    }

    buffer.push(DOT);
    let period = buffer.len();
    extend(buffer, zero_padding_before, ZERO)?;
    let before = buffer.len();
    append_digits(buffer, fraction, 10, false, 0)?;
    let written = (buffer.len() - before) as i32;

    if include_trailing_zeros && written < significant_decimals {
        extend(buffer, significant_decimals - written - zero_padding_before, ZERO)?;
    }
    if !include_trailing_zeros && period == buffer.len() {
        buffer.truncate(period - 1);
    }
    Ok(())
}

fn append_scientific_number(
    buffer: &mut Vec<u16>,
    x: f64,
    precision: i32,
    repr: bool,
    use_significant_numbers: bool,
) -> Result<(), Error> {
    let mut x = x;
    let mut exponent: i32 = 0;
    // Two passes, so that a value which rounds up past its own magnitude (`%.2e` of 95) settles.
    for _ in 0..2 {
        if x >= 1.0 {
            while x >= 10.0 {
                x /= 10.0;
                exponent += 1;
            }
        } else {
            while x > 0.0 && x < 1.0 {
                x *= 10.0;
                exponent -= 1;
            }
        }
        x = round_to_precision(x, precision);
    }
    if use_significant_numbers {
        append_significant_number(buffer, x, precision, repr)?;
    } else {
        append_precision_number(buffer, x, precision, repr)?;
    }
    buffer.push(u16::from(b'e'));
    buffer.push(if exponent >= 0 { PLUS } else { MINUS });
    append_digits(buffer, f64::from(exponent.abs()), 10, true, 2)
}

fn next_option(f: &[u16], i: usize) -> Result<u16, Error> {
    f.get(i)
        .copied()
        .ok_or_else(|| Error::runtime("incomplete option to 'format'"))
}

fn format(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let f = string_arg(ctx, 1, "format")?;
    let mut result: Vec<u16> = Vec::new();
    let mut argc = 2;
    let mut i = 0;
    while i < f.len() {
        let mut c = f[i];
        if c != ESC {
            result.push(c);
            i += 1;
            continue;
        }
        i += 1;
        c = next_option(&f, i)?;
        if c == ESC {
            result.push(ESC);
            i += 1;
            continue;
        }

        let mut repr = false;
        let mut zero_padding = false;
        let mut left_justify = false;
        let mut show_plus = false;
        let mut space_for_sign = false;
        loop {
            match ascii(c) {
                b'-' => left_justify = true,
                b'+' => show_plus = true,
                b' ' => space_for_sign = true,
                b'#' => repr = true,
                b'0' => zero_padding = true,
                _ => break,
            }
            i += 1;
            c = next_option(&f, i)?;
        }

        let mut width: i32 = 0;
        while (ZERO..=NINE).contains(&c) {
            width = width.wrapping_mul(10).wrapping_add(i32::from(c - ZERO));
            i += 1;
            c = next_option(&f, i)?;
        }

        let mut precision: i32 = 0;
        let mut has_precision = false;
        if c == DOT {
            has_precision = true;
            i += 1;
            c = next_option(&f, i)?;
            while (ZERO..=NINE).contains(&c) {
                precision = precision.wrapping_mul(10).wrapping_add(i32::from(c - ZERO));
                i += 1;
                c = next_option(&f, i)?;
            }
        }

        if left_justify {
            zero_padding = false;
        }

        // First pass: what the specifier needs, so that the second pass can share the arithmetic.
        let mut base = 10;
        let mut upper_case = false;
        let mut default_precision = 6;
        let mut base_prepend: &[u8] = b"";
        match ascii(c) {
            b'c' => zero_padding = false,
            b'o' => {
                base = 8;
                default_precision = 1;
                base_prepend = b"0";
            }
            b'x' => {
                base = 16;
                default_precision = 1;
                base_prepend = b"0x";
            }
            b'X' => {
                base = 16;
                default_precision = 1;
                upper_case = true;
                base_prepend = b"0X";
            }
            b'u' | b'd' | b'i' => default_precision = 1,
            b'e' | b'g' | b'f' => {}
            b'E' | b'G' => upper_case = true,
            b's' => zero_padding = false,
            // %q neither needs nor supports width
            b'q' => width = 0,
            _ => {
                return Err(Error::runtime(format!(
                    "invalid option '%{}' to 'format'",
                    String::from_utf16_lossy(&[c])
                )));
            }
        }

        if !has_precision {
            precision = default_precision;
        }
        if has_precision && base != 10 {
            zero_padding = false;
        }
        let pad = if zero_padding { ZERO } else { SPACE };

        // Pad first and delete a prefix of the padding later, which is how upstream reaches the
        // right width whatever the specifier appended.
        let start = result.len();
        if !left_justify {
            extend(&mut result, width, pad)?;
        }

        match ascii(c) {
            b'c' => result.push(ctx.check_number(argc, "format")? as i32 as u16),
            b'o' | b'x' | b'X' | b'u' => {
                let mut value = ctx.check_number(argc, "format")? as i64;
                if value < 0 {
                    value += 1 << 32;
                }
                if repr {
                    if base == 8 {
                        let mut digits = 0;
                        let mut rest = value;
                        while rest > 0 {
                            rest /= 8;
                            digits += 1;
                        }
                        if precision <= digits {
                            result.extend(base_prepend.iter().map(|&byte| u16::from(byte)));
                        }
                    } else if base == 16 && value != 0 {
                        result.extend(base_prepend.iter().map(|&byte| u16::from(byte)));
                    }
                }
                if value != 0 || precision > 0 {
                    append_digits(&mut result, value as f64, base, false, precision)?;
                }
            }
            b'd' | b'i' => {
                let mut value = ctx.check_number(argc, "format")? as i64;
                if value < 0 {
                    result.push(MINUS);
                    value = value.wrapping_neg();
                } else if show_plus {
                    result.push(PLUS);
                } else if space_for_sign {
                    result.push(SPACE);
                }
                if value != 0 || precision > 0 {
                    append_digits(&mut result, value as f64, base, false, precision)?;
                }
            }
            b'e' | b'E' | b'f' => {
                let value = ctx.check_number(argc, "format")?;
                let special = value.is_infinite() || value.is_nan();
                let mut magnitude = value;
                if is_negative(magnitude) {
                    if !special {
                        result.push(MINUS);
                    }
                    magnitude = -magnitude;
                } else if show_plus {
                    result.push(PLUS);
                } else if space_for_sign {
                    result.push(SPACE);
                }
                if special {
                    result.extend(number_to_string(value).encode_utf16());
                } else if ascii(c) == b'f' {
                    append_precision_number(&mut result, magnitude, precision, repr)?;
                } else {
                    append_scientific_number(&mut result, magnitude, precision, repr, false)?;
                }
            }
            b'g' | b'G' => {
                // Precision is significant digits for %g
                if precision <= 0 {
                    precision = 1;
                }
                let value = ctx.check_number(argc, "format")?;
                let special = value.is_infinite() || value.is_nan();
                let mut magnitude = value;
                if is_negative(magnitude) {
                    if !special {
                        result.push(MINUS);
                    }
                    magnitude = -magnitude;
                } else if show_plus {
                    result.push(PLUS);
                } else if space_for_sign {
                    result.push(SPACE);
                }
                if special {
                    result.extend(number_to_string(value).encode_utf16());
                } else {
                    let x = round_to_significant_numbers(magnitude, precision);
                    // %f when 1e-4 <= |x| < 10^precision, %e otherwise.
                    if x == 0.0 || (x >= 1e-4 && x < ipow(10, precision) as f64) {
                        let integral_size = if x == 0.0 {
                            1
                        } else if x.floor() == 0.0 {
                            0
                        } else {
                            let mut rest = x;
                            let mut size = 1;
                            while rest >= 10.0 {
                                rest /= 10.0;
                                size += 1;
                            }
                            size
                        };
                        append_significant_number(&mut result, x, precision - integral_size, repr)?;
                    } else {
                        append_scientific_number(&mut result, x, precision - 1, repr, true)?;
                    }
                }
            }
            b's' => {
                let text = string_arg(ctx, argc, "format")?;
                // `Math.min(precision, length)` of a precision that overflowed is negative, and
                // upstream's copy loop then writes nothing.
                let n = if has_precision {
                    usize::try_from(precision).unwrap_or(0).min(text.len())
                } else {
                    text.len()
                };
                result.extend_from_slice(&text[..n]);
            }
            b'q' => {
                let text = string_arg(ctx, argc, "format")?;
                result.push(u16::from(b'"'));
                for unit in text {
                    match ascii(unit) {
                        // Upstream appends one backslash for a backslash, not two.
                        b'\\' => result.push(u16::from(b'\\')),
                        b'\n' => result.extend([u16::from(b'\\'), u16::from(b'\n')]),
                        b'\r' => result.extend([u16::from(b'\\'), u16::from(b'r')]),
                        b'"' => result.extend([u16::from(b'\\'), u16::from(b'"')]),
                        _ => result.push(unit),
                    }
                }
                result.push(u16::from(b'"'));
            }
            _ => return Err(Error::runtime("Internal error")),
        }

        let written = (result.len() - start) as i32;
        if left_justify {
            let missing = width - written;
            if missing > 0 {
                extend(&mut result, missing, SPACE)?;
            }
        } else {
            let surplus = (written - width).min(width);
            if surplus > 0 {
                result.drain(start..start + surplus as usize);
            }
            if zero_padding {
                // Zero padding moves a sign in front of the zeros. Upstream reads one past the end
                // of the buffer when the specifier wrote nothing at all (`%02.0d` of 0).
                let position = usize::try_from(start as i64 + i64::from(width - surplus)).ok();
                let sign = position
                    .and_then(|position| result.get(position).copied())
                    .filter(|&unit| matches!(unit, PLUS | MINUS | SPACE));
                if let (Some(position), Some(sign)) = (position, sign) {
                    result[position] = ZERO;
                    result[start] = sign;
                }
            }
        }
        if upper_case {
            for unit in &mut result[start..] {
                if (0x61..=0x7a).contains(unit) {
                    *unit -= 32;
                }
            }
        }
        argc += 1;
        i += 1;
    }
    one_string(ctx, &result)
}
