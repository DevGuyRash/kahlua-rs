//! Kahlua2's `StringLib`, ported from `core/src/se/krka/kahlua/stdlib/StringLib.java`.
//!
//! A Kahlua string is a Java `String`, so every index, length, pattern class and format width
//! here counts UTF-16 code units. The pattern engine and `format` are Kahlua's own (its port of
//! `lstrlib` and its hand-written float formatting), not PUC Lua's; where the two differ the
//! comments say so and this port follows Kahlua.

use kahlua_java::number_to_string;

use crate::{Ctx, Error, Lua, NativeFn, Ret, StrRef, Value, ValueType, heap::OUT_OF_MEMORY};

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
        lua.register_java_native(table, name, name, function, crate::vm::JavaNativeIdentity::StringLib)?;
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

/// Upstream takes a substring whose end lies before its start, or past the end of the string, when
/// a back reference has moved the match backwards; both throw a Java exception there.
fn slice(src: &[u16], start: usize, end: usize) -> Result<Vec<u16>, Error> {
    src.get(start..end)
        .map(<[u16]>::to_vec)
        .ok_or_else(|| Error::runtime("invalid capture index"))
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
    // As in Kahlua, the results take the arguments' own slots (`setTop(nReturns)`), so a long
    // `string.byte` reaches the same length against the same stack limit.
    ctx.set_top(count as usize)?;
    for (slot, unit) in s[from..from + count as usize].iter().enumerate() {
        ctx.set_slot(slot, Value::Number(f64::from(*unit)))?;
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
    // `StringBuffer.reverse` puts valid surrogate pairs back in order and moves past each pair.
    if text.iter().any(|&unit| (0xd800..0xe000).contains(&unit)) {
        let mut i = 0;
        while i + 1 < text.len() {
            let (low, high) = (text[i], text[i + 1]);
            if (0xdc00..0xe000).contains(&low) && (0xd800..0xdc00).contains(&high) {
                text.swap(i, i + 1);
                i += 2;
            } else {
                i += 1;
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
            // Upstream takes a substring of negative length here and throws a Java exception. A
            // length below `CAP_POSITION` only arises from a back reference stepping backwards.
            len if len < 0 => Err(Error::runtime("unfinished capture")),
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
        // Java subtracts two remaining-length counts, which is signed: a back reference that moved
        // the match backwards closes the capture with a negative length.
        self.captures[level].len = s as isize - self.captures[level].init as isize;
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

fn has_special_chars(ctx: &Ctx<'_>, pattern: &crate::LuaStr) -> Result<bool, Error> {
    let mut units = pattern.units();
    while units.len() > 4096 {
        if units.by_ref().take(4096).any(is_special) {
            return Ok(true);
        }
        ctx.poll_interrupt()?;
    }
    Ok(units.any(is_special))
}

fn push_one_capture(
    ctx: &mut Ctx<'_>,
    matcher: &Matcher<'_>,
    index: usize,
    whole: Option<(usize, usize)>,
) -> Result<(), Error> {
    // Upstream pushes the whole match for capture zero when the pattern had no captures.
    let (start, end) = match matcher.capture(index)? {
        Some(Captured::Position(position)) => return ctx.push(Value::Number(position as f64)),
        Some(Captured::Slice(start, end)) => (start, end),
        None => match whole.filter(|_| index == 0) {
            Some(whole) => whole,
            None => return Err(Error::runtime("invalid capture index")),
        },
    };
    let text = slice(matcher.src, start, end)?;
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
    find_aux(ctx, true).map_err(|error| pattern_exception(ctx, error))
}

fn string_match(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    find_aux(ctx, false).map_err(|error| pattern_exception(ctx, error))
}

fn find_aux(ctx: &mut Ctx<'_>, find: bool) -> Result<Ret, Error> {
    let name = if find { "find" } else { "match" };
    let source = ctx.check_str(1, name)?;
    let pattern = ctx.check_str(2, name)?;
    let start = ctx.opt_number(3);
    let plain = ctx.arg(4).truthy();
    let source = ctx.vm.heap.string(source);
    let pattern = ctx.vm.heap.string(pattern);
    let len = source.len() as i32;
    // Kahlua counts a negative start back from the end without the usual `+ 1`.
    let mut init = start.map_or(0, |value| (value as i32).wrapping_sub(1));
    if init < 0 {
        init = init.wrapping_add(len).max(0);
    } else if init > len {
        init = len;
    }
    let init = init as usize;

    if find && (plain || !has_special_chars(ctx, pattern)?) {
        let position = source.index_of(pattern, init, || ctx.poll_interrupt())?;
        ctx.poll_interrupt()?;
        if let Some(position) = position {
            let end = position + pattern.len();
            ctx.push(Value::Number((position + 1) as f64))?;
            ctx.push(Value::Number(end as f64))?;
            return Ok(Ret::Values(2));
        }
    } else {
        let source: Vec<_> = source.units().collect();
        let pattern: Vec<_> = pattern.units().collect();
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
    gsub_aux(ctx).map_err(|error| pattern_exception(ctx, error))
}

/// StringLib's pattern dispatch rethrows the exception as a RuntimeException with a cause.
#[cold]
fn pattern_exception(ctx: &Ctx<'_>, mut error: Error) -> Error {
    if ctx.dialect().java_error_messages && error.kind == crate::ErrorKind::Runtime {
        let mut message: Vec<u16> = error
            .exception
            .name()
            .encode_utf16()
            .chain(": ".encode_utf16())
            .collect();
        ctx.vm.heap.append_error_message(&mut message, &error);
        error.set_message_units(message);
        error.exception = crate::error::JavaException::Runtime;
        error.value = Value::Nil;
    }
    error
}

fn gsub_aux(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let source = string_arg(ctx, 1, "gsub")?;
    let pattern = string_arg(ctx, 2, "gsub")?;
    let replacement = ctx.require_arg(3, "gsub")?;
    // A string or number replacement is expanded here; a table or function is consulted per match.
    let template = ctx.vm.raw_string(replacement)?.map(|text| units_of(ctx, text));
    if template.is_none() && !matches!(replacement, Value::Function(_) | Value::Table(_)) {
        let mut message: Vec<_> = "string/function/table expected, got ".encode_utf16().collect();
        ctx.vm.heap.append_java_units(&mut message, replacement, false);
        return Err(Error::runtime_units(message));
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
        Some(Captured::Slice(start, stop)) => slice(matcher.src, start, stop)?,
        None => slice(matcher.src, s, end)?,
    };
    let key = Value::Str(ctx.heap().intern_units(&matched)?);
    let value = match replacement {
        Value::Table(table) => ctx.heap().get(table, key)?,
        // Kahlua calls it with the match and two nils (`thread.call(repl, match, null, null)`), so a function
        // that counts its arguments sees three. A call can collect, so `key` is interned again below rather
        // than kept across it.
        function => ctx
            .call(function, &[key, Value::Nil, Value::Nil])?
            .first()
            .copied()
            .unwrap_or(Value::Nil),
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
            result.extend_from_slice(&slice(matcher.src, s, end)?);
        } else {
            let index = usize::try_from(i64::from(c) - i64::from(b'1')).unwrap_or(usize::MAX);
            match matcher.capture(index)? {
                Some(Captured::Position(position)) => result.extend(number_to_string(position as f64).encode_utf16()),
                Some(Captured::Slice(start, stop)) => result.extend_from_slice(&slice(matcher.src, start, stop)?),
                None => {
                    return Err(Error::java(
                        crate::error::JavaException::Kahlua,
                        "invalid capture index",
                    ));
                }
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
        // `digits[(int) (value - newValue * base)]`: Java's cast saturates as `as i32` does, and floating error
        // in a large value can leave the remainder outside the table, where Java's array index throws and Lua
        // catches it. A value that is not finite leaves upstream appending zeros for ever.
        let digit = (value - next * base_value) as i32;
        let Some(&unit) = usize::try_from(digit).ok().and_then(|at| DIGITS.get(at)) else {
            return Err(Error::java(
                crate::error::JavaException::ArrayIndex,
                format!("Index {digit} out of bounds for length {}", DIGITS.len()),
            ));
        };
        buffer.push(u16::from(unit));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Lua;
    use kahlua_compiler::{Constant, Proto, opcode::*};

    fn new_lua() -> Lua {
        let mut lua = Lua::new_bare();
        lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
        lua
    }

    /// Pinned, because a collection runs at every safe point when stress is on and nothing else
    /// roots a value a test holds between calls.
    fn text(lua: &mut Lua, value: &str) -> Value {
        let value = Value::Str(lua.heap_mut().intern(value).unwrap());
        lua.pin(value);
        value
    }

    fn utf16(lua: &mut Lua, units: &[u16]) -> Value {
        let value = Value::Str(lua.heap_mut().intern_units(units).unwrap());
        lua.pin(value);
        value
    }

    fn new_table(lua: &mut Lua) -> Value {
        let value = Value::Table(lua.heap_mut().new_table().unwrap());
        lua.pin(value);
        value
    }

    fn library(lua: &mut Lua, name: &str) -> Value {
        let Value::Table(table) = lua.get_global("string") else {
            panic!("string library is a table")
        };
        let key = text(lua, name);
        lua.heap().rawget(table, key)
    }

    /// Strings as themselves and numbers through `tostring`, which is how the upstream suite
    /// compares results.
    fn show(lua: &Lua, value: Value) -> String {
        match value {
            Value::Nil => "nil".into(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => number_to_string(n),
            Value::Str(s) => lua.heap().string(s).to_utf8_lossy(),
            other => panic!("unexpected result {other:?}"),
        }
    }

    fn call(lua: &mut Lua, name: &str, args: &[Value]) -> Vec<String> {
        let function = library(lua, name);
        let values = lua.call(function, args).unwrap();
        values.into_iter().map(|value| show(lua, value)).collect()
    }

    fn call1(lua: &mut Lua, name: &str, args: &[Value]) -> String {
        let values = call(lua, name, args);
        assert_eq!(values.len(), 1, "expected one result, got {values:?}");
        values.into_iter().next().unwrap()
    }

    fn units(lua: &mut Lua, name: &str, args: &[Value]) -> Vec<u16> {
        let function = library(lua, name);
        let values = lua.call(function, args).unwrap();
        let Some(Value::Str(string)) = values.first().copied() else {
            panic!("expected a string, got {values:?}")
        };
        lua.heap().string(string).units().collect()
    }

    fn fails(lua: &mut Lua, name: &str, args: &[Value]) -> String {
        let function = library(lua, name);
        let error = lua.call(function, args).unwrap_err();
        error.message.as_deref().unwrap_or("<value>").to_string()
    }

    fn number(value: f64) -> Value {
        Value::Number(value)
    }

    // -----------------------------------------------------------------------------------------
    // sub, byte, char, lower, upper, reverse
    // -----------------------------------------------------------------------------------------

    /// Expected values from `tests/upstream/string.lua`.
    #[test]
    fn sub_bounds_follow_upstream() {
        let mut lua = new_lua();
        let cases: &[(f64, f64, &str)] = &[
            (-1.0, 5.0, ""),
            (0.0, 5.0, "Hello"),
            (1.0, 5.0, "Hello"),
            (2.0, 5.0, "ello"),
            (1.0, -1.0, "Hello world"),
            (1.0, -5.0, "Hello w"),
            (1.0, -7.0, "Hello"),
            (1.0, 0.0, ""),
            (1.0, -25.0, ""),
            (-5.0, -1.0, "world"),
            (-500.0, 500.0, "Hello world"),
            (500.0, -500.0, ""),
            (12.0, 1000.0, ""),
        ];
        for &(start, end, expected) in cases {
            let s = text(&mut lua, "Hello world");
            let got = call1(&mut lua, "sub", &[s, number(start), number(end)]);
            assert_eq!(got, expected, "sub({start}, {end})");
        }
        // Without a third argument the end is -1.
        let s = text(&mut lua, "Hello world");
        assert_eq!(call1(&mut lua, "sub", &[s, number(-5.0)]), "world");
        // A number converts, as `rawTostring` does.
        assert_eq!(
            call1(&mut lua, "sub", &[number(1234.0), number(2.0), number(3.0)]),
            "23"
        );
    }

    /// Expected values from `tests/upstream/string.lua`, plus hand-worked UTF-16 cases.
    #[test]
    fn byte_and_char_count_utf16_units() {
        let mut lua = new_lua();
        let hello = text(&mut lua, "Hello world");
        assert_eq!(
            call(&mut lua, "byte", &[hello, number(1.0), number(5.0)]),
            ["72", "101", "108", "108", "111"]
        );
        let digits = text(&mut lua, "123");
        let single: &[(f64, &str)] = &[
            (1.0, "49"),
            (2.0, "50"),
            (3.0, "51"),
            (-1.0, "51"),
            (-2.0, "50"),
            (-3.0, "49"),
        ];
        for &(index, expected) in single {
            assert_eq!(call(&mut lua, "byte", &[digits, number(index)]), [expected]);
        }
        for index in [4.0, 0.0, -4.0] {
            assert!(call(&mut lua, "byte", &[digits, number(index)]).is_empty());
        }
        assert_eq!(call(&mut lua, "byte", &[digits, number(-4.0), number(3.0)]).len(), 3);
        assert_eq!(call(&mut lua, "byte", &[digits, number(-2.0), number(10.0)]).len(), 2);

        assert_eq!(call1(&mut lua, "char", &[number(65.0)]), "A");
        assert_eq!(units(&mut lua, "char", &[number(0.0)]), [0]);
        assert_eq!(call(&mut lua, "char", &[]), [""]);
        // U+20AC is one unit above 255; U+1F986 is the surrogate pair D83E DD86.
        let euro = text(&mut lua, "\u{20ac}");
        assert_eq!(call(&mut lua, "byte", &[euro, number(1.0)]), ["8364"]);
        assert_eq!(units(&mut lua, "char", &[number(8364.0)]), [0x20ac]);
        let duck = text(&mut lua, "\u{1f986}");
        assert_eq!(
            call(&mut lua, "byte", &[duck, number(1.0), number(2.0)]),
            ["55358", "56710"]
        );
        // `(char) num` keeps the low sixteen bits of a saturating narrowing cast.
        assert_eq!(units(&mut lua, "char", &[number(65536.0)]), [0]);
        assert_eq!(units(&mut lua, "char", &[number(-1.0)]), [0xffff]);
        assert_eq!(units(&mut lua, "char", &[number(f64::NAN)]), [0]);
    }

    #[test]
    fn case_and_reverse_follow_java_string() {
        let mut lua = new_lua();
        let hello = text(&mut lua, "Hello world");
        assert_eq!(call1(&mut lua, "lower", &[hello]), "hello world");
        assert_eq!(call1(&mut lua, "upper", &[hello]), "HELLO WORLD");
        for (input, reversed) in [
            ("hello world", "dlrow olleh"),
            ("", ""),
            ("a", "a"),
            ("\u{c5}\u{c4}\u{d6}", "\u{d6}\u{c4}\u{c5}"),
        ] {
            let s = text(&mut lua, input);
            assert_eq!(call1(&mut lua, "reverse", &[s]), reversed);
        }
        // `String.toUpperCase` uses the full Unicode mappings: the Javadoc's own example is
        // "\u00df" upper-casing to "\u0053\u0053".
        let sharp_s = text(&mut lua, "\u{df}");
        assert_eq!(call1(&mut lua, "upper", &[sharp_s]), "SS");
        let nordic = text(&mut lua, "\u{c5}\u{c4}\u{d6}");
        assert_eq!(call1(&mut lua, "lower", &[nordic]), "\u{e5}\u{e4}\u{f6}");
        // `StringBuffer.reverse` never reverses a valid surrogate pair.
        let duck = text(&mut lua, "a\u{1f986}b");
        assert_eq!(call1(&mut lua, "reverse", &[duck]), "b\u{1f986}a");
        // An unpaired surrogate is still one unit and keeps its place.
        let lone = utf16(&mut lua, &[0x41, 0xd800, 0x42]);
        assert_eq!(units(&mut lua, "reverse", &[lone]), [0x42, 0xd800, 0x41]);
    }

    // -----------------------------------------------------------------------------------------
    // find, match, gsub
    // -----------------------------------------------------------------------------------------

    /// Expected values from `tests/upstream/string.lua`.
    #[test]
    fn find_matches_upstream() {
        let mut lua = new_lua();
        let s = text(&mut lua, "Hello world");
        let cases: &[(&str, &[&str])] = &[
            ("[Hello][Hello][Hello]", &["1", "3"]),
            ("[hello][hello][hello]", &["2", "4"]),
            ("worl", &["7", "10"]),
            ("worlld", &["nil"]),
            ("%w%w%w%w%w", &["1", "5"]),
            ("%w%w%w%w%w%w", &["nil"]),
        ];
        for &(pattern, expected) in cases {
            let p = text(&mut lua, pattern);
            assert_eq!(call(&mut lua, "find", &[s, p]), expected, "find({pattern})");
        }
        let five = text(&mut lua, "%w%w%w%w%w");
        assert_eq!(call(&mut lua, "find", &[s, five, number(5.0)]), ["7", "11"]);
        assert_eq!(call(&mut lua, "find", &[s, five, number(8.0)]), ["nil"]);

        let abcd = text(&mut lua, "abcdabcd");
        let bc = text(&mut lua, "bc");
        assert_eq!(call(&mut lua, "find", &[abcd, bc]), ["2", "3"]);
        let cd = text(&mut lua, "cd");
        assert_eq!(call(&mut lua, "find", &[abcd, cd, number(10.0)]), ["nil"]);
        // Kahlua counts a negative start back from the end without the usual `+ 1`.
        assert_eq!(call(&mut lua, "find", &[abcd, cd, number(-4.0)]), ["7", "8"]);
        assert_eq!(call(&mut lua, "find", &[abcd, cd, number(-8.0)]), ["3", "4"]);
        for (pattern, expected) in [
            ("bcd$", vec!["6", "8"]),
            ("abc$", vec!["nil"]),
            ("^abcdabcd$", vec!["1", "8"]),
            ("^abcd$", vec!["nil"]),
        ] {
            let p = text(&mut lua, pattern);
            assert_eq!(call(&mut lua, "find", &[abcd, p]), expected, "find({pattern})");
        }
        // A plain search, because the pattern holds no special characters.
        let dollars = text(&mut lua, "123$^xy");
        let plain = text(&mut lua, "3$^x");
        assert_eq!(call(&mut lua, "find", &[dollars, plain]), ["3", "6"]);
        // `plain` forces it even when the pattern does.
        let magic = text(&mut lua, "1+1");
        let digits = text(&mut lua, "1+1=2");
        assert_eq!(
            call(&mut lua, "find", &[digits, magic, Value::Nil, Value::Bool(true)]),
            ["1", "3"]
        );
        let balanced = text(&mut lua, "6 - (x + (y^2 - 3z) / 7xy)");
        let paren = text(&mut lua, "%b()");
        assert_eq!(call(&mut lua, "find", &[balanced, paren]), ["5", "26"]);
        let reversed = text(&mut lua, "%b)(");
        assert_eq!(call(&mut lua, "find", &[balanced, reversed]), ["nil"]);
    }

    #[test]
    fn literal_find_uses_code_unit_positions_across_storage_widths() {
        let mut lua = new_lua();
        let wide = utf16(&mut lua, &[0xd800, 0xe9, 0x141, 0xe9]);
        let latin = utf16(&mut lua, &[0xe9]);
        let surrogate = utf16(&mut lua, &[0xd800]);
        let empty = text(&mut lua, "");
        assert_eq!(call(&mut lua, "find", &[wide, latin, number(3.0)]), ["4", "4"]);
        assert_eq!(call(&mut lua, "find", &[wide, surrogate]), ["1", "1"]);
        assert_eq!(call(&mut lua, "find", &[latin, surrogate]), ["nil"]);
        assert_eq!(call(&mut lua, "find", &[wide, empty, number(9.0)]), ["5", "4"]);
    }

    #[test]
    fn literal_find_keeps_matches_across_search_blocks() {
        let mut lua = new_lua();
        let source = text(&mut lua, &format!("{}{}!", "x".repeat(255), "a".repeat(300)));
        let short = text(&mut lua, "xaa");
        let long = text(&mut lua, &format!("{}!", "a".repeat(300)));
        assert_eq!(
            call(&mut lua, "find", &[source, short, number(1.0), Value::Bool(true)]),
            ["255", "257"]
        );
        assert_eq!(call(&mut lua, "find", &[source, long]), ["256", "556"]);
    }

    /// Expected values from `tests/upstream/string.lua`.
    #[test]
    fn quantifiers_match_upstream() {
        let mut lua = new_lua();
        let s = text(&mut lua, "wxyzabcd1111;.,");
        let cases: &[(&str, &str, &str)] = &[
            ("cd1*", "7", "12"),
            ("bce?d11", "6", "10"),
            ("1-", "1", "0"),
            ("1-1", "9", "9"),
            ("1*1", "9", "12"),
            ("1+1", "9", "12"),
        ];
        for &(pattern, start, end) in cases {
            let p = text(&mut lua, pattern);
            assert_eq!(call(&mut lua, "find", &[s, p]), [start, end], "find({pattern})");
        }
    }

    /// Expected values from `tests/upstream/string.lua`.
    #[test]
    fn match_returns_captures_and_positions() {
        let mut lua = new_lua();
        let s = text(&mut lua, "Hello world");
        for (pattern, expected) in [("Hello", "Hello"), ("H.l%D%w", "Hello"), ("H[e][lo][lo][lo]", "Hello")] {
            let p = text(&mut lua, pattern);
            assert_eq!(call1(&mut lua, "match", &[s, p]), expected);
        }
        for (subject, pattern, expected) in [
            ("q", "^[%a_]$", "q"),
            ("_", "^[%a_]$", "_"),
            ("1", "^[%w]$", "1"),
            ("1", "^[%a_%w]$", "1"),
        ] {
            let subject = text(&mut lua, subject);
            let pattern = text(&mut lua, pattern);
            assert_eq!(call1(&mut lua, "match", &[subject, pattern]), expected);
        }
        let word = text(&mut lua, "break");
        let pattern = text(&mut lua, "^([%a_][%w_]*)()");
        assert_eq!(call(&mut lua, "match", &[word, pattern]), ["break", "6"]);

        let s = text(&mut lua, "12345abcdef");
        let cases: &[(&str, &[&str])] = &[
            ("(45ab)", &["45ab"]),
            ("cd()", &["10"]),
            ("(23)%d%d%a(bc)", &["23", "bc"]),
            ("%d(%d%d(%a%a)%a)%a", &["45abc", "ab"]),
            ("%d(%d%a(%a)())%a(%x%a)", &["5ab", "b", "8", "de"]),
            ("%d(%u%l)", &["nil"]),
        ];
        for &(pattern, expected) in cases {
            let p = text(&mut lua, pattern);
            assert_eq!(call(&mut lua, "match", &[s, p]), expected, "match({pattern})");
        }
        let p = text(&mut lua, "(45ab)");
        assert_eq!(call(&mut lua, "find", &[s, p]), ["4", "7", "45ab"]);
        let p = text(&mut lua, "cd()");
        assert_eq!(call(&mut lua, "find", &[s, p]), ["8", "9", "10"]);
        let p = text(&mut lua, "(23)%d%d%a(bc)");
        assert_eq!(call(&mut lua, "find", &[s, p]), ["2", "8", "23", "bc"]);
    }

    /// The Lua 5.1 manual, section 5.4.1: classes, sets, `%b`, `%f` and anchors.
    #[test]
    fn patterns_follow_the_manual() {
        let mut lua = new_lua();
        let cases: &[(&str, &str, &str)] = &[
            // Classes.
            ("hello 42!", "%d%d", "42"),
            ("hello 42!", "%a+", "hello"),
            ("hello 42!", "%s", " "),
            ("hello 42!", "%p", "!"),
            ("hello 42!", "%u", "nil"),
            ("Hello", "%u", "H"),
            ("Hello", "%l+", "ello"),
            ("tab\there", "%c", "\t"),
            ("0xFe", "%x%x$", "Fe"),
            ("a\0b", "a%zb", "a\0b"),
            // Negated classes.
            ("hello 42!", "%D+", "hello "),
            ("hello", "[^aeiou]+", "h"),
            // Sets and ranges.
            ("hello", "[a-e]", "e"),
            ("hello", "[%a-]+", "hello"),
            ("a-b", "[a%-b]+", "a-b"),
            ("]x[", "[%]]", "]"),
            // Quantifiers.
            ("<<x>>", "<-x", "<<x"),
            ("aaa", "a-", ""),
            ("abc", ".-c", "abc"),
            // Balanced and frontier.
            ("(nested (here))", "%b()", "(nested (here))"),
            ("THE (quick) fox", "%f[%a]%a+", "THE"),
            ("THE (quick) fox", "%f[%l]%a+", "quick"),
            // Anchors.
            ("hello", "^h", "h"),
            ("hello", "^e", "nil"),
            ("hello", "o$", "o"),
            ("hello", "l$", "nil"),
            ("hello", "^hello$", "hello"),
            // A dollar that is not last is a literal.
            ("a$b", "a$b", "a$b"),
        ];
        for &(subject, pattern, expected) in cases {
            let s = text(&mut lua, subject);
            let p = text(&mut lua, pattern);
            assert_eq!(
                call1(&mut lua, "match", &[s, p]),
                expected,
                "match({subject:?}, {pattern:?})"
            );
        }
        // The empty match at the end of the string is reachable.
        let s = text(&mut lua, "abc");
        let p = text(&mut lua, "");
        assert_eq!(call(&mut lua, "find", &[s, p, number(4.0)]), ["4", "3"]);
        // Classes count UTF-16 units, through Java's Unicode-aware `Character` tests.
        let nordic = text(&mut lua, "\u{c5}\u{e4}1");
        let upper = text(&mut lua, "%u");
        assert_eq!(call1(&mut lua, "match", &[nordic, upper]), "\u{c5}");
        let lower = text(&mut lua, "%l");
        assert_eq!(call1(&mut lua, "match", &[nordic, lower]), "\u{e4}");
        let word = text(&mut lua, "%w+");
        assert_eq!(call1(&mut lua, "match", &[nordic, word]), "\u{c5}\u{e4}1");
        // Arabic-Indic digits are category Nd, so `Character.isDigit` accepts them; `½` is No,
        // so it does not.
        let eastern = text(&mut lua, "\u{664}");
        let digit = text(&mut lua, "%d");
        assert_eq!(call1(&mut lua, "match", &[eastern, digit]), "\u{664}");
        let half = text(&mut lua, "\u{bd}");
        assert_eq!(call1(&mut lua, "match", &[half, digit]), "nil");
    }

    /// Expected values from `tests/upstream/string.lua`.
    #[test]
    fn gsub_matches_upstream() {
        let mut lua = new_lua();
        let s = text(&mut lua, "Hello world");
        let word = text(&mut lua, "(%w+)");
        let la = text(&mut lua, "la");
        assert_eq!(call(&mut lua, "gsub", &[s, word, la]), ["la la", "2"]);
        let twice = text(&mut lua, "%1 %1");
        assert_eq!(
            call(&mut lua, "gsub", &[s, word, twice]),
            ["Hello Hello world world", "2"]
        );
        let plain = text(&mut lua, "%w+");
        let whole = text(&mut lua, "%0 %0");
        assert_eq!(
            call(&mut lua, "gsub", &[s, plain, whole, number(1.0)]),
            ["Hello Hello world", "1"]
        );
        let sentence = text(&mut lua, "Hello world from Lua");
        let pairs = text(&mut lua, "(%w+)%s*(%w+)");
        let swap = text(&mut lua, "%2 %1");
        assert_eq!(
            call(&mut lua, "gsub", &[sentence, pairs, swap]),
            ["world Hello Lua from", "2"]
        );
        // A per cent escapes itself; a trailing per cent reads the NUL past the end.
        let a = text(&mut lua, "a");
        let escaped = text(&mut lua, "%%");
        assert_eq!(call(&mut lua, "gsub", &[a, a, escaped]), ["%", "1"]);
        let dangling = text(&mut lua, "%");
        assert_eq!(call(&mut lua, "gsub", &[a, a, dangling]), ["\0", "1"]);
        // A number replacement converts, as `rawTostring` does.
        let letters = text(&mut lua, "ahoj babi");
        let set = text(&mut lua, "[ab]");
        assert_eq!(call(&mut lua, "gsub", &[letters, set, number(1.0)]), ["1hoj 111i", "4"]);
        let xy = text(&mut lua, "XY");
        assert_eq!(call(&mut lua, "gsub", &[letters, set, xy]), ["XYhoj XYXYXYi", "4"]);
        // An anchored pattern substitutes at most once.
        let abc = text(&mut lua, "aaa");
        let anchored = text(&mut lua, "^a");
        let b = text(&mut lua, "b");
        assert_eq!(call(&mut lua, "gsub", &[abc, anchored, b]), ["baa", "1"]);
        // Zero and negative limits substitute nothing.
        for limit in [0.0, -3.0] {
            assert_eq!(call(&mut lua, "gsub", &[abc, a, b, number(limit)]), ["aaa", "0"]);
        }
        // An empty match advances one unit at a time.
        let empty = text(&mut lua, "");
        assert_eq!(call(&mut lua, "gsub", &[abc, empty, b]), ["bababab", "4"]);
        // A pattern with no captures has nothing for `%1`.
        let roman = text(&mut lua, "cxxMMMCDLVI");
        let lowers = text(&mut lua, "%l+");
        let group = text(&mut lua, "(%1)");
        assert_eq!(
            fails(&mut lua, "gsub", &[roman, lowers, group]),
            "invalid capture index"
        );
    }

    fn joined(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        // Returns the argument upper-cased, to prove the match reaches a called replacement.
        let argument = ctx.check_str(1, "joined")?;
        let text = units_of(ctx, argument);
        let upper = map_case(&text, true);
        one_string(ctx, &upper)
    }

    fn nothing(_ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        Ok(Ret::Values(0))
    }

    fn truthy(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        ctx.push(Value::Bool(true))?;
        Ok(Ret::Values(1))
    }

    #[test]
    fn gsub_consults_tables_and_functions() {
        let mut lua = new_lua();
        // Every call back into Lua is a collection point, so run this one under stress.
        lua.gc_stress(true);
        let subject = text(&mut lua, "hello brave new world");
        let word = text(&mut lua, "%w+");

        let replacements = new_table(&mut lua);
        let Value::Table(table) = replacements else {
            unreachable!()
        };
        let key = text(&mut lua, "hello");
        let value = text(&mut lua, "HI");
        lua.heap_mut().rawset(table, key, value).unwrap();
        assert_eq!(
            call(&mut lua, "gsub", &[subject, word, replacements]),
            ["HI brave new world", "4"]
        );

        let function = Value::Function(lua.register("joined", joined).unwrap());
        assert_eq!(
            call(&mut lua, "gsub", &[subject, word, function]),
            ["HELLO BRAVE NEW WORLD", "4"]
        );
        // Nothing returned keeps the match.
        let function = Value::Function(lua.register("nothing", nothing).unwrap());
        assert_eq!(
            call(&mut lua, "gsub", &[subject, word, function]),
            ["hello brave new world", "4"]
        );
        // Anything that is not a string or a number lands as Java's "null".
        let function = Value::Function(lua.register("truthy", truthy).unwrap());
        assert_eq!(
            call(&mut lua, "gsub", &[subject, word, function]),
            ["null null null null", "4"]
        );
        // A capture, not the whole match, is what a replacement is asked about.
        let first = text(&mut lua, "(%w)%w*");
        let function = Value::Function(lua.register("joined", joined).unwrap());
        assert_eq!(call(&mut lua, "gsub", &[subject, first, function]), ["H B N W", "4"]);
        // A position capture reaches a table as the number's own text, and because what a
        // replacement is asked about is also what is kept when it answers nothing, an unmatched
        // position leaves the number behind rather than the word.
        let positions = new_table(&mut lua);
        let Value::Table(table) = positions else { unreachable!() };
        let key = text(&mut lua, "1");
        let value = text(&mut lua, "<1>");
        lua.heap_mut().rawset(table, key, value).unwrap();
        let at_start = text(&mut lua, "()%w+");
        assert_eq!(
            call(&mut lua, "gsub", &[subject, at_start, positions]),
            ["<1> 7 13 17", "4"]
        );
        let bad = text(&mut lua, "x");
        assert_eq!(
            fails(&mut lua, "gsub", &[subject, word, Value::Bool(true), bad]),
            "string/function/table expected, got true"
        );
    }

    /// Kahlua's `checkCapture` inverts PUC Lua's test, so a back reference never matches.
    #[test]
    fn back_references_raise_kahluas_inverted_error() {
        let mut lua = new_lua();
        let s = text(&mut lua, "abcabc");
        for pattern in ["(abc)%1", "(a)%1", "%1"] {
            let p = text(&mut lua, pattern);
            assert_eq!(
                fails(&mut lua, "match", &[s, p]),
                "invalid capture index",
                "match({pattern})"
            );
        }
    }

    /// A back reference to the capture it sits inside is the one Kahlua lets through, and it moves
    /// the match backwards. Nothing here may index out of its own string.
    #[test]
    fn a_back_reference_inside_its_own_capture_moves_backwards() {
        let mut lua = new_lua();
        let subject = text(&mut lua, "abcabc");
        // The capture closes empty where the step back lands on its own start.
        let p = text(&mut lua, "(b%1)");
        assert_eq!(call1(&mut lua, "match", &[subject, p]), "");
        let p = text(&mut lua, "(a%1)");
        assert_eq!(call(&mut lua, "find", &[subject, p]), ["1", "0", ""]);
        let dot = text(&mut lua, ".");
        // The match is empty, so each "a" takes the replacement and is then copied over.
        assert_eq!(call(&mut lua, "gsub", &[subject, p, dot]), [".abc.abc", "2"]);
        // Elsewhere the capture closes with a negative length, and upstream's own branches decide
        // what that means: one step back is `CAP_UNFINISHED`, two is `CAP_POSITION`.
        let p = text(&mut lua, "(%1)");
        assert_eq!(
            fails(&mut lua, "match", &[subject, p, number(2.0)]),
            "unfinished capture"
        );
        let p = text(&mut lua, "(%1%1)");
        assert_eq!(call1(&mut lua, "match", &[subject, p, number(3.0)]), "3");
        let p = text(&mut lua, "(bc%1%1)");
        assert_eq!(call1(&mut lua, "match", &[subject, p, number(2.0)]), "");
    }

    #[test]
    fn malformed_patterns_report_kahluas_wording() {
        let mut lua = new_lua();
        let s = text(&mut lua, "abc");
        let cases: &[(&str, &str)] = &[
            ("%", "malformed pattern (ends with '%')"),
            ("[a", "malformed pattern (missing ']')"),
            ("%ba", "unbalanced pattern"),
            ("%fa", "missing '[' after '%%f' in pattern"),
            (")", "invalid pattern capture"),
        ];
        for &(pattern, expected) in cases {
            let p = text(&mut lua, pattern);
            assert_eq!(fails(&mut lua, "match", &[s, p]), expected, "match({pattern})");
        }
        // A capture left open is reported when it is pushed.
        let open = text(&mut lua, "(a");
        assert_eq!(fails(&mut lua, "match", &[s, open]), "unfinished capture");
    }

    #[test]
    fn deep_patterns_fail_instead_of_overflowing() {
        let mut lua = new_lua();
        let s = text(&mut lua, "aaaa");
        let p = text(&mut lua, &"a-".repeat(MAX_MATCH_DEPTH + 1));
        assert_eq!(fails(&mut lua, "match", &[s, p]), "pattern too complex");
        // One below the limit still matches.
        let p = text(&mut lua, &"a-".repeat(MAX_MATCH_DEPTH - 2));
        assert_eq!(call1(&mut lua, "match", &[s, p]), "");
    }

    // -----------------------------------------------------------------------------------------
    // format
    // -----------------------------------------------------------------------------------------

    #[derive(Clone, Copy)]
    enum Arg {
        N(f64),
        S(&'static str),
    }

    fn format_args(lua: &mut Lua, template: &str, args: &[Arg]) -> Vec<Value> {
        let mut values = vec![text(lua, template)];
        for argument in args {
            values.push(match *argument {
                Arg::N(value) => number(value),
                Arg::S(value) => text(lua, value),
            });
        }
        values
    }

    fn formatted(lua: &mut Lua, template: &str, args: &[Arg]) -> String {
        let values = format_args(lua, template, args);
        call1(lua, "format", &values)
    }

    /// Expected values from `tests/upstream/format.lua`.
    #[test]
    fn format_matches_upstream() {
        use Arg::{N, S};
        let mut lua = new_lua();
        let cases: &[(&str, &str, &[Arg])] = &[
            ("-0.0", "%.1f", &[N(-0.0)]),
            ("-inf", "%.1f", &[N(f64::NEG_INFINITY)]),
            ("inf", "%.1f", &[N(f64::INFINITY)]),
            ("nan", "%.1f", &[N(f64::NAN)]),
            ("5,8,13,21", "%d,%d,%d,%d", &[N(5.0), N(8.0), N(13.0), N(21.0)]),
            ("     hello", "%10s", &[S("hello")]),
            ("     hello", "%010s", &[S("hello")]),
            ("hello", "%1s", &[S("hello")]),
            ("00012", "%05d", &[N(12.0)]),
            ("12   ", "%-05d", &[N(12.0)]),
            ("12   ", "%-5d", &[N(12.0)]),
            ("a    ", "%-5s", &[S("a")]),
            ("  +12", "%+5d", &[N(12.0)]),
            ("+12", "%+1d", &[N(12.0)]),
            ("12.1", "%1.1f", &[N(12.125)]),
            ("12.12", "%1.2f", &[N(12.125)]),
            ("12.125", "%1.3f", &[N(12.125)]),
            ("12.1250", "%1.4f", &[N(12.125)]),
            (" 12.1250", "%8.4f", &[N(12.125)]),
            ("12.1250 ", "%-8.4f", &[N(12.125)]),
            ("+12.1250 ", "%-+9.4f", &[N(12.125)]),
            ("'                hell'", "'%20.4s'", &[S("hello")]),
            ("!12.!", "!%#.0f!", &[N(12.3456)]),
            ("!12!", "!%.0f!", &[N(12.3456)]),
            ("!12.3!", "!%.1f!", &[N(12.3456)]),
            ("!12.35!", "!%.2f!", &[N(12.3456)]),
            ("!12.346!", "!%.3f!", &[N(12.3456)]),
            ("!12.3456!", "!%.4f!", &[N(12.3456)]),
            ("!12.34560!", "!%.5f!", &[N(12.3456)]),
            ("!12.345600!", "!%.6f!", &[N(12.3456)]),
            ("0173", "%.4o", &[N(123.0)]),
            ("2322", "%.4o", &[N(1234.0)]),
            ("0173", "%#.4o", &[N(123.0)]),
            ("02322", "%#.4o", &[N(1234.0)]),
            ("-0.1", "%+1.1f", &[N(-0.1)]),
            ("+0.1", "%+1.1f", &[N(0.1)]),
            (" 0.1", "% 1.1f", &[N(0.1)]),
            ("-123", "% 1.0f", &[N(-123.0)]),
            (" 123", "% 1.0f", &[N(123.0)]),
            ("+000012.23", "%+010.2f", &[N(12.23)]),
            ("0.0000001000", "%.10f", &[N(0.0000001)]),
            ("0.0000001235", "%.10f", &[N(0.00000012347)]),
            ("1.e+00", "%#.e", &[N(1.0)]),
            ("1.235e+00", "%#.3e", &[N(1.23456)]),
            ("1.235E+03", "%#.3E", &[N(1234.56)]),
            ("+00000000001.235E+17", "%+020.3E", &[N(123456789123456789.0)]),
            ("+00000000001.235E-14", "%+020.3E", &[N(1.234_567_891_234_567_9e-14)]),
            ("0.0001", "%g", &[N(0.0001)]),
            ("0.000100000", "%#g", &[N(0.0001)]),
            ("-0.000100000", "%#g", &[N(-0.0001)]),
            ("1e-05", "%g", &[N(0.00001)]),
            ("1.00000e-05", "%#g", &[N(0.00001)]),
            ("-1.00000e-05", "%#g", &[N(-0.00001)]),
            ("1.", "%#.0g", &[N(1.2345678)]),
            ("1.", "%#.1g", &[N(1.2345678)]),
            ("1.2", "%#.2g", &[N(1.2345678)]),
            ("1.23", "%#.3g", &[N(1.2345678)]),
            ("1.", "%#.0g", &[N(1.0)]),
            ("1.", "%#.1g", &[N(1.0)]),
            ("1.0", "%#.2g", &[N(1.0)]),
            ("1.00", "%#.3g", &[N(1.0)]),
            ("100.", "%#.3g", &[N(100.0)]),
            ("100.0", "%#.4g", &[N(100.0)]),
            ("100.00", "%#.5g", &[N(100.0)]),
            ("100", "%.4g", &[N(100.0)]),
            ("1e+07", "%.4g", &[N(10000000.0)]),
            (" 1e+07", "% .4g", &[N(10000000.0)]),
            ("+1e+07", "%+.4g", &[N(10000000.0)]),
            ("1.000e+07", "%#.4g", &[N(10000000.0)]),
            ("1.09692", "%#g", &[N(1.0969153711619073)]),
            ("5.1", "%#.2g", &[N(5.061974531368081)]),
            ("1.23e+06", "%g", &[N(1230000.0)]),
            ("1.23000e+06", "%#g", &[N(1230000.0)]),
            ("                -025", "%#20.3d", &[N(-25.66494878296039)]),
            ("             -1.e+02", "%#20.0e", &[N(-95.05946110773807)]),
            ("2", "%.0f", &[N(2.5)]),
            ("4", "%.0f", &[N(3.5)]),
            ("4", "%.0f", &[N(4.5)]),
            ("6", "%.0f", &[N(5.5)]),
            ("0", "%d", &[N(0.2)]),
            ("0", "%d", &[N(0.9)]),
            ("1", "%d", &[N(1.9)]),
            (" 19", "% 3.2d", &[N(19.0)]),
            ("", "%.0u", &[N(0.4)]),
            ("", "%.0o", &[N(0.4)]),
            ("", "%.0x", &[N(0.4)]),
            ("", "%.0X", &[N(0.4)]),
            ("", "%.0d", &[N(0.4)]),
            ("", "%.0i", &[N(0.4)]),
            ("0", "%#.0o", &[N(0.0)]),
            ("", "%#.0x", &[N(0.0)]),
            ("", "%#.0X", &[N(0.0)]),
            ("1", "%#.0u", &[N(1.4)]),
            ("01", "%#.0o", &[N(1.4)]),
            ("0x1", "%#.0x", &[N(1.4)]),
            ("0X1", "%#.0X", &[N(1.4)]),
            ("1", "%#.0d", &[N(1.4)]),
            ("1", "%#.0i", &[N(1.4)]),
            ("0x07", "%#.2x", &[N(7.0)]),
            ("0X07", "%#.2X", &[N(7.0)]),
            ("07", "%#.2o", &[N(7.0)]),
            ("0x7", "%#x", &[N(7.0)]),
            ("0X7", "%#X", &[N(7.0)]),
            ("07", "%#o", &[N(7.0)]),
            ("000", "%#.3x", &[N(0.0)]),
            ("0000000001", "%#010o", &[N(1.0)]),
            ("        01", "%#010.0o", &[N(1.0)]),
            ("     00001", "%#010.5o", &[N(1.0)]),
            ("   0x00001", "%#010.5x", &[N(1.0)]),
            ("   0x00001", "%#10.5x", &[N(1.0)]),
            ("     00001", "%010.5x", &[N(1.0)]),
            ("     00001", "%10.5x", &[N(1.0)]),
            ("inf", "%f", &[N(f64::INFINITY)]),
            ("-inf", "%f", &[N(f64::NEG_INFINITY)]),
            ("nan", "%f", &[N(f64::NAN)]),
            ("+inf", "%+f", &[N(f64::INFINITY)]),
            ("+inf", "%+e", &[N(f64::INFINITY)]),
            ("+INF", "%+E", &[N(f64::INFINITY)]),
            ("+inf", "%+g", &[N(f64::INFINITY)]),
            ("+INF", "%+G", &[N(f64::INFINITY)]),
            ("-inf", "%+f", &[N(f64::NEG_INFINITY)]),
            ("-inf", "%+e", &[N(f64::NEG_INFINITY)]),
            ("-INF", "%+E", &[N(f64::NEG_INFINITY)]),
            ("-inf", "%+g", &[N(f64::NEG_INFINITY)]),
            ("-INF", "%+G", &[N(f64::NEG_INFINITY)]),
            ("1.0e+02", "%#.2g", &[N(99.9)]),
            // The specifier table at the end of format.lua.
            ("%", "%%", &[]),
            ("x", "%c", &[N(120.0)]),
            ("-1", "%d", &[N(-1.0)]),
            ("1", "%d", &[N(1.0)]),
            ("1", "%d", &[S("1")]),
            ("1", "%d", &[N(1.1)]),
            ("10", "%d", &[N(10.0)]),
            ("255", "%d", &[N(255.0)]),
            ("-1.000000e+00", "%e", &[N(-1.0)]),
            ("1.000000e+00", "%e", &[S("1")]),
            ("1.100000e+00", "%e", &[N(1.1)]),
            ("1.000000e+01", "%e", &[N(10.0)]),
            ("2.550000e+02", "%e", &[N(255.0)]),
            ("-1.000000E+00", "%E", &[N(-1.0)]),
            ("1.100000E+00", "%E", &[N(1.1)]),
            ("2.550000E+02", "%E", &[N(255.0)]),
            ("-1.000000", "%f", &[N(-1.0)]),
            ("1.100000", "%f", &[N(1.1)]),
            ("10.000000", "%f", &[N(10.0)]),
            ("255.000000", "%f", &[N(255.0)]),
            ("-1", "%g", &[N(-1.0)]),
            ("1.1", "%g", &[N(1.1)]),
            ("10", "%g", &[N(10.0)]),
            ("255", "%g", &[N(255.0)]),
            ("1.1", "%G", &[N(1.1)]),
            ("-1", "%i", &[N(-1.0)]),
            ("1", "%i", &[N(1.1)]),
            ("1", "%o", &[N(1.1)]),
            ("12", "%o", &[N(10.0)]),
            ("377", "%o", &[N(255.0)]),
            ("", "%s", &[S("")]),
            ("abc", "%s", &[S("abc")]),
            ("1", "%s", &[N(1.0)]),
            ("1", "%u", &[N(1.1)]),
            ("10", "%u", &[N(10.0)]),
            ("255", "%u", &[N(255.0)]),
            ("1", "%x", &[N(1.1)]),
            ("a", "%x", &[N(10.0)]),
            ("ff", "%x", &[N(255.0)]),
            ("1", "%X", &[N(1.1)]),
            ("A", "%X", &[N(10.0)]),
            ("FF", "%X", &[N(255.0)]),
            // %q, whose backslash escape is upstream's single backslash.
            ("\"\\\n\"", "%q", &[S("\n")]),
            ("\"\\r\"", "%q", &[S("\r")]),
            ("\"\\\"\"", "%q", &[S("\"")]),
            ("\"\t\"", "%q", &[S("\t")]),
            ("\"\\\"", "%q", &[S("\\")]),
        ];
        for &(expected, template, args) in cases {
            assert_eq!(formatted(&mut lua, template, args), expected, "format({template:?})");
        }
        // %c takes the low sixteen bits, so 255 is one unit.
        let values = format_args(&mut lua, "%c", &[N(255.0)]);
        assert_eq!(units(&mut lua, "format", &values), [255]);
        // An unsigned conversion adds 2^32 to a negative value.
        assert!(formatted(&mut lua, "%.0x", &[N(-1.0)]).starts_with("ffffffff"));
    }

    /// Expected values from `tests/upstream/format_generated.lua`, every line of it: each is
    /// `testformat(expected, template, argument)` with three plain quoted strings.
    #[test]
    fn format_matches_the_generated_corpus() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/upstream/format_generated.lua");
        let source = std::fs::read_to_string(path).expect("the upstream corpus is in the repository");
        let mut lua = new_lua();
        let mut checked = 0;
        for line in source.lines() {
            if !line.starts_with("testformat(") {
                continue;
            }
            let parts: Vec<&str> = line.split('"').collect();
            assert_eq!(parts.len(), 7, "unexpected corpus line {line}");
            let (expected, template, argument) = (parts[1], parts[3], parts[5]);
            let values = vec![text(&mut lua, template), text(&mut lua, argument)];
            assert_eq!(
                call1(&mut lua, "format", &values),
                expected,
                "format({template:?}, {argument:?})"
            );
            checked += 1;
        }
        assert_eq!(checked, 2154);
    }

    #[test]
    fn format_rejects_incomplete_and_unknown_options() {
        let mut lua = new_lua();
        for template in ["%", "% ", "%.", "%111", "%111.111", "%-", "%0"] {
            let f = text(&mut lua, template);
            assert_eq!(
                fails(&mut lua, "format", &[f]),
                "incomplete option to 'format'",
                "format({template:?})"
            );
        }
        for template in ["%..f", "%...f", "%y", "%\u{20ac}"] {
            let f = text(&mut lua, template);
            let expected = format!(
                "invalid option '%{}' to 'format'",
                template
                    .chars()
                    .nth(1 + usize::from(template.starts_with("%.")))
                    .unwrap()
            );
            assert_eq!(fails(&mut lua, "format", &[f]), expected, "format({template:?})");
        }
    }

    /// A width that upstream answers by exhausting the Java heap, and a precision that leaves it
    /// appending zeros for ever, both fail here with the heap's own error.
    #[test]
    fn format_bounds_what_upstream_cannot_finish() {
        let mut lua = new_lua();
        let f = text(&mut lua, "%2000000000d");
        assert_eq!(fails(&mut lua, "format", &[f, number(1.0)]), OUT_OF_MEMORY);
        // `roundToPrecision` overflows to infinity, which upstream prints one zero at a time.
        let f = text(&mut lua, "%.18f");
        assert_eq!(fails(&mut lua, "format", &[f, number(1e300)]), OUT_OF_MEMORY);
        // A precision past 2^63 makes `ipow` overflow to zero, so upstream's own answer is a
        // zero and the precision in zeros; the port keeps it.
        let expected = std::format!("0.{}", "0".repeat(400));
        assert_eq!(formatted(&mut lua, "%.400f", &[Arg::N(1.5)]), expected);
        // A value too small for `roundToSignificantNumbers` to scale reads as zero instead of
        // spinning in its second loop.
        assert_eq!(formatted(&mut lua, "%g", &[Arg::N(1e-320)]), "0");
    }

    // -----------------------------------------------------------------------------------------
    // Registration and argument errors
    // -----------------------------------------------------------------------------------------

    #[test]
    fn argument_errors_use_kahluas_wording() {
        let mut lua = new_lua();
        // `luaAssert(nArguments >= 1, ...)` comes before the argument is read.
        for name in ["byte", "lower", "upper", "reverse"] {
            assert_eq!(fails(&mut lua, name, &[]), "not enough arguments", "{name}()");
        }
        // The missing-argument message keeps upstream's missing space.
        assert_eq!(fails(&mut lua, "sub", &[]), "missing argument #1to 'sub'");
        assert_eq!(fails(&mut lua, "sub", &[number(1.0)]), "missing argument #2to 'sub'");
        assert_eq!(fails(&mut lua, "gsub", &[]), "missing argument #1to 'gsub'");
        let a = text(&mut lua, "a");
        assert_eq!(fails(&mut lua, "gsub", &[a, a]), "missing argument #3to 'gsub'");
        assert_eq!(fails(&mut lua, "format", &[]), "missing argument #1to 'format'");
        let d = text(&mut lua, "%d");
        assert_eq!(fails(&mut lua, "format", &[d]), "missing argument #2to 'format'");
        // A value that is neither a string nor a number is reported as "got nil", as
        // `KahluaUtil.getStringArg` does.
        let table = new_table(&mut lua);
        assert_eq!(
            fails(&mut lua, "sub", &[table, number(1.0)]),
            "bad argument #1 to 'sub' (string expected, got nil)"
        );
        assert_eq!(
            fails(&mut lua, "char", &[table]),
            "bad argument #1 to 'char' (double expected, got nil)"
        );
        let s = text(&mut lua, "x");
        assert_eq!(
            fails(&mut lua, "find", &[s, table]),
            "bad argument #2 to 'find' (string expected, got nil)"
        );
        assert_eq!(
            fails(&mut lua, "match", &[s, table]),
            "bad argument #2 to 'match' (string expected, got nil)"
        );
    }

    #[test]
    fn the_library_is_its_own_index() {
        let mut lua = new_lua();
        let library = lua.get_global("string");
        let Value::Table(table) = library else {
            panic!("string library is a table")
        };
        let key = text(&mut lua, "__index");
        assert_eq!(lua.heap().rawget(table, key), library);
        for name in [
            "sub", "char", "byte", "lower", "upper", "reverse", "format", "find", "match", "gsub",
        ] {
            let key = text(&mut lua, name);
            assert!(
                matches!(lua.heap().rawget(table, key), Value::Function(_)),
                "string.{name} is a function"
            );
        }
        // The same table is the metatable of every string.
        let getmetatable = lua.get_global("getmetatable");
        let s = text(&mut lua, "x");
        assert_eq!(lua.call(getmetatable, &[s]).unwrap(), [library]);
    }

    /// `("Hello"):upper()` compiled by hand, so the method call goes through the VM's own
    /// string metatable rather than through this module.
    #[test]
    fn methods_reach_the_library_through_the_metatable() {
        let mut lua = new_lua();
        let proto = Proto {
            name: Default::default(),
            source: "fixture".into(),
            line_defined: 0,
            last_line_defined: 0,
            num_upvalues: 0,
            num_params: 0,
            is_vararg: false,
            max_stack_size: 4,
            lines: (1..=4).collect(),
            code: vec![
                abx(OP_LOADK, 0, 0),
                abc(OP_SELF, 1, 0, BITRK | 1),
                abc(OP_CALL, 1, 2, 2),
                abc(OP_RETURN, 1, 2, 0),
            ],
            constants: vec![
                Constant::String("Hello".encode_utf16().collect()),
                Constant::String("upper".encode_utf16().collect()),
            ],
            protos: Vec::new(),
            local_vars: Vec::new(),
            upvalue_names: Vec::new(),
        };
        let closure = lua.load_proto(proto, "fixture").unwrap();
        let values = lua.call(closure, &[]).unwrap();
        assert_eq!(
            values.iter().map(|&value| show(&lua, value)).collect::<Vec<_>>(),
            ["HELLO"]
        );
    }
}
