//! The lexical half of Kahlua2's `LexState`: the token scanner and the wording of its errors.
//!
//! Kahlua reads the source from a `Reader`, so `current` is a Java `char`, a UTF-16 code unit, and `EOZ` is -1.
//! It collects a token's text in a `byte[]`, casting each unit to a byte (`LexState.save`), and builds the string
//! from those bytes as UTF-8 (`LexState.newstring`). So `"\195\169"` is the one unit U+00E9, `"\255"` is the
//! replacement character, and a non-ASCII character written into a literal is cut to its low byte and then decoded.
//! This port does the same, byte buffer and all, through [`kahlua_java::decode_utf8`].

use std::sync::Arc;

use crate::CompileError;

pub(crate) const EOZ: i32 = -1;
const UCHAR_MAX: i32 = 255;
/// `Integer.MAX_VALUE - 2`, the line count `inclinenumber` refuses to pass.
const MAX_INT: u32 = i32::MAX as u32 - 2;

/* ORDER RESERVED */
pub(crate) const TK_AND: i32 = 257;
pub(crate) const TK_BREAK: i32 = 258;
pub(crate) const TK_DO: i32 = 259;
pub(crate) const TK_ELSE: i32 = 260;
pub(crate) const TK_ELSEIF: i32 = 261;
pub(crate) const TK_END: i32 = 262;
pub(crate) const TK_FALSE: i32 = 263;
pub(crate) const TK_FOR: i32 = 264;
pub(crate) const TK_FUNCTION: i32 = 265;
pub(crate) const TK_IF: i32 = 266;
pub(crate) const TK_IN: i32 = 267;
pub(crate) const TK_LOCAL: i32 = 268;
pub(crate) const TK_NIL: i32 = 269;
pub(crate) const TK_NOT: i32 = 270;
pub(crate) const TK_OR: i32 = 271;
pub(crate) const TK_REPEAT: i32 = 272;
pub(crate) const TK_RETURN: i32 = 273;
pub(crate) const TK_THEN: i32 = 274;
pub(crate) const TK_TRUE: i32 = 275;
pub(crate) const TK_UNTIL: i32 = 276;
pub(crate) const TK_WHILE: i32 = 277;
pub(crate) const TK_CONCAT: i32 = 278;
pub(crate) const TK_DOTS: i32 = 279;
pub(crate) const TK_EQ: i32 = 280;
pub(crate) const TK_GE: i32 = 281;
pub(crate) const TK_LE: i32 = 282;
pub(crate) const TK_NE: i32 = 283;
pub(crate) const TK_NUMBER: i32 = 284;
pub(crate) const TK_NAME: i32 = 285;
pub(crate) const TK_STRING: i32 = 286;
pub(crate) const TK_EOS: i32 = 287;

const FIRST_RESERVED: i32 = TK_AND;

const LUAX_TOKENS: [&str; 31] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or",
    "repeat", "return", "then", "true", "until", "while", "..", "...", "==", ">=", "<=", "~=", "<number>", "<name>",
    "<string>", "<eof>",
];

/// `'"' + s + '"'` in Lua's error wording: `LUA_QS`.
pub(crate) fn lua_qs(s: &str) -> String {
    format!("'{s}'")
}

fn is_alnum(c: i32) -> bool {
    is_digit(c) || (c >= 'a' as i32 && c <= 'z' as i32) || (c >= 'A' as i32 && c <= 'Z' as i32) || c == '_' as i32
}

fn is_alpha(c: i32) -> bool {
    (c >= 'a' as i32 && c <= 'z' as i32) || (c >= 'A' as i32 && c <= 'Z' as i32)
}

fn is_digit(c: i32) -> bool {
    c >= '0' as i32 && c <= '9' as i32
}

fn is_space(c: i32) -> bool {
    c <= ' ' as i32
}

/// The reserved word a token's text spells, if any. Reserved words are ASCII, so a non-ASCII unit means no match.
fn reserved(units: &[u16]) -> Option<i32> {
    const LONGEST: usize = 8; // "function"
    if units.is_empty() || units.len() > LONGEST {
        return None;
    }
    let mut bytes = [0u8; LONGEST];
    for (slot, &u) in bytes.iter_mut().zip(units) {
        if u >= 0x80 {
            return None;
        }
        *slot = u as u8;
    }
    let text = std::str::from_utf8(&bytes[..units.len()]).ok()?;
    let index = LUAX_TOKENS[..(TK_WHILE + 1 - FIRST_RESERVED) as usize]
        .iter()
        .position(|&t| t == text)?;
    Some(FIRST_RESERVED + index as i32)
}

/// UTF-16 code units as a Rust string, with an unpaired surrogate becoming U+FFFD, for error messages and names.
pub(crate) fn units_to_string(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// A token and the semantic information `llex` produced with it.
#[derive(Clone, Default)]
pub(crate) struct Token {
    pub(crate) token: i32,
    /// The value of a `TK_NUMBER`.
    pub(crate) r: f64,
    /// The text of a `TK_NAME` or `TK_STRING`.
    pub(crate) ts: Option<Arc<[u16]>>,
}

pub(crate) struct Lexer {
    src: Vec<u16>,
    pos: usize,
    current: i32,
    pub(crate) linenumber: u32,
    pub(crate) lastline: u32,
    pub(crate) t: Token,
    pub(crate) lookahead: Token,
    /// The bytes of the token last scanned: a literal's own text, which `newstring` decodes and `txtToken`
    /// reports in an error.
    buff: Vec<u8>,
    /// The chunk id compile errors are positioned in (`LexState.source`).
    pub(crate) source: Arc<str>,
}

impl Lexer {
    pub(crate) fn new(src: &[u16], source: &str) -> Self {
        let mut lexer = Self {
            src: src.to_vec(),
            pos: 0,
            current: EOZ,
            linenumber: 1,
            lastline: 1,
            t: Token::default(),
            lookahead: Token {
                token: TK_EOS, // no look-ahead token
                ..Token::default()
            },
            buff: Vec::with_capacity(32),
            source: Arc::from(source),
        };
        lexer.next_char(); // Kahlua reads the first character before building the LexState
        lexer.skip_shebang();
        lexer
    }

    fn next_char(&mut self) {
        self.current = match self.src.get(self.pos) {
            Some(&u) => {
                self.pos += 1;
                i32::from(u)
            }
            None => EOZ,
        };
    }

    fn curr_is_newline(&self) -> bool {
        self.current == '\n' as i32 || self.current == '\r' as i32
    }

    fn save_and_next(&mut self) {
        self.save(self.current);
        self.next_char();
    }

    fn save(&mut self, c: i32) {
        self.buff.push(c as u8); // `buff[nbuff++] = (byte) c`
    }

    fn skip_shebang(&mut self) {
        if self.current == '#' as i32 {
            while !self.curr_is_newline() && self.current != EOZ {
                self.next_char();
            }
        }
    }

    fn inclinenumber(&mut self) -> Result<(), CompileError> {
        let old = self.current;
        debug_assert!(self.curr_is_newline());
        self.next_char(); // skip '\n' or '\r'
        if self.curr_is_newline() && self.current != old {
            self.next_char(); // skip '\n\r' or '\r\n'
        }
        self.linenumber += 1;
        if self.linenumber >= MAX_INT {
            return Err(self.syntaxerror("chunk has too many lines"));
        }
        Ok(())
    }

    fn check_next(&mut self, set: &str) -> bool {
        if self.current < 0 || !set.chars().any(|c| c as i32 == self.current) {
            return false;
        }
        self.save_and_next();
        true
    }

    // =============================================================
    // errors
    // =============================================================

    fn token2str(&self, token: i32) -> String {
        if token < FIRST_RESERVED {
            if token < ' ' as i32 {
                format!("char({token})")
            } else {
                units_to_string(&[token as u16])
            }
        } else {
            LUAX_TOKENS[(token - FIRST_RESERVED) as usize].to_string()
        }
    }

    fn txt_token(&self, token: i32) -> String {
        match token {
            // `new String(buff, 0, nbuff)`, which reads the bytes in the platform's charset: UTF-8 on every
            // JDK this port is checked against.
            TK_NAME | TK_STRING | TK_NUMBER => units_to_string(&self.buff_units()),
            _ => self.token2str(token),
        }
    }

    /// `LexState.lexerror`: `chunk:line: message` plus `` near `token` `` unless `token` is 0.
    pub(crate) fn lexerror(&self, msg: &str, token: i32) -> CompileError {
        if token >= FIRST_RESERVED + LUAX_TOKENS.len() as i32 {
            return CompileError::token_index(token - FIRST_RESERVED, LUAX_TOKENS.len());
        }
        let message = if token != 0 {
            format!(
                "{}:{}: {} near `{}`",
                self.source,
                self.linenumber,
                msg,
                self.txt_token(token)
            )
        } else {
            format!("{}:{}: {}", self.source, self.linenumber, msg)
        };
        CompileError::at(&self.source, self.linenumber, message)
    }

    pub(crate) fn syntaxerror(&self, msg: &str) -> CompileError {
        self.lexerror(msg, self.t.token)
    }

    pub(crate) fn error_expected(&self, token: i32) -> CompileError {
        self.syntaxerror(&format!("{} expected", lua_qs(&self.token2str(token))))
    }

    pub(crate) fn error_match(&self, what: i32, who: i32, where_: u32) -> CompileError {
        if where_ == self.linenumber {
            self.error_expected(what)
        } else {
            self.syntaxerror(&format!(
                "{} expected (to close {} at line {})",
                lua_qs(&self.token2str(what)),
                lua_qs(&self.token2str(who)),
                where_
            ))
        }
    }

    // =============================================================
    // the scanner
    // =============================================================

    /// `newstring(buff, offset, len)`: `new String(bytes, "UTF-8")` over that part of the buffer.
    fn newstring(&self, offset: usize, len: usize) -> Arc<[u16]> {
        Arc::from(kahlua_java::decode_utf8(&self.buff[offset..offset + len]))
    }

    /// The whole buffer decoded, as `new String(buff, 0, nbuff)` reads it.
    fn buff_units(&self) -> Vec<u16> {
        kahlua_java::decode_utf8(&self.buff)
    }

    fn str2d(&self, token: &mut Token) -> Result<(), CompileError> {
        match crate::num::str2d(&self.buff_units()) {
            Some(d) => {
                token.r = d;
                Ok(())
            }
            None => Err(self.lexerror("malformed number", TK_NUMBER)),
        }
    }

    fn read_numeral(&mut self, token: &mut Token) -> Result<(), CompileError> {
        debug_assert!(is_digit(self.current));
        loop {
            self.save_and_next();
            if !(is_digit(self.current) || self.current == '.' as i32) {
                break;
            }
        }
        if self.check_next("Ee") {
            // 'E'?
            self.check_next("+-"); // optional exponent sign
        }
        while is_alnum(self.current) || self.current == '_' as i32 {
            self.save_and_next();
        }
        self.str2d(token)
    }

    fn skip_sep(&mut self) -> i32 {
        let mut count = 0;
        let s = self.current;
        debug_assert!(s == '[' as i32 || s == ']' as i32);
        self.save_and_next();
        while self.current == '=' as i32 {
            self.save_and_next();
            count += 1;
        }
        if self.current == s { count } else { -count - 1 }
    }

    /// `read_long_string`. `for_string` is Kahlua's `token != null`: a long comment throws its text away.
    ///
    /// Kahlua counts an opening `[[` inside the string in a `cont` variable it never reads, so the first closing
    /// `]]` ends the string. Lua 5.1 built with `LUA_COMPAT_LSTR` instead requires `]]` for each nested `[[`.
    fn read_long_string(&mut self, for_string: bool, sep: i32) -> Result<Option<Arc<[u16]>>, CompileError> {
        self.save_and_next(); // skip 2nd '['
        if self.curr_is_newline() {
            // string starts with a newline?
            self.inclinenumber()?; // skip it
        }
        loop {
            if self.current == EOZ {
                let msg = if for_string {
                    "unfinished long string"
                } else {
                    "unfinished long comment"
                };
                return Err(self.lexerror(msg, TK_EOS));
            } else if self.current == '[' as i32 {
                if self.skip_sep() == sep {
                    self.save_and_next(); // skip 2nd '['
                }
            } else if self.current == ']' as i32 {
                if self.skip_sep() == sep {
                    self.save_and_next(); // skip 2nd ']'
                    break;
                }
            } else if self.curr_is_newline() {
                self.save('\n' as i32);
                self.inclinenumber()?;
                if !for_string {
                    self.buff.clear(); // avoid wasting space
                }
            } else if for_string {
                self.save_and_next();
            } else {
                self.next_char();
            }
        }
        if for_string {
            let skip = 2 + sep as usize;
            debug_assert!(self.buff.len() >= 2 * skip);
            let len = self.buff.len().saturating_sub(2 * skip);
            Ok(Some(self.newstring(skip, len)))
        } else {
            Ok(None)
        }
    }

    fn read_string(&mut self, del: i32, token: &mut Token) -> Result<(), CompileError> {
        self.save_and_next();
        while self.current != del {
            if self.current == EOZ {
                return Err(self.lexerror("unfinished string", TK_EOS));
            } else if self.curr_is_newline() {
                return Err(self.lexerror("unfinished string", TK_STRING));
            } else if self.current == '\\' as i32 {
                self.next_char(); // do not save the '\'
                let c = match self.current {
                    c if c == 'a' as i32 => 0x07, // bell
                    c if c == 'b' as i32 => 0x08, // backspace
                    c if c == 'f' as i32 => 0x0c, // form feed
                    c if c == 'n' as i32 => 0x0a, // newline
                    c if c == 'r' as i32 => 0x0d, // carriage return
                    c if c == 't' as i32 => 0x09, // tab
                    c if c == 'v' as i32 => 0x0b, // vertical tab
                    c if c == '\n' as i32 || c == '\r' as i32 => {
                        self.save('\n' as i32);
                        self.inclinenumber()?;
                        continue;
                    }
                    EOZ => continue, // will raise an error next loop
                    c if !is_digit(c) => {
                        self.save_and_next(); // handles \\, \", \', and \?
                        continue;
                    }
                    _ => {
                        // \xxx
                        let mut i = 0;
                        let mut c = 0;
                        loop {
                            c = 10 * c + (self.current - '0' as i32);
                            self.next_char();
                            i += 1;
                            if i >= 3 || !is_digit(self.current) {
                                break;
                            }
                        }
                        if c > UCHAR_MAX {
                            return Err(self.lexerror("escape sequence too large", TK_STRING));
                        }
                        self.save(c);
                        continue;
                    }
                };
                self.save(c);
                self.next_char();
            } else {
                self.save_and_next();
            }
        }
        self.save_and_next(); // skip delimiter
        token.ts = Some(self.newstring(1, self.buff.len() - 2));
        Ok(())
    }

    fn llex(&mut self, token: &mut Token) -> Result<i32, CompileError> {
        self.buff.clear();
        loop {
            if self.curr_is_newline() {
                self.inclinenumber()?;
                continue;
            }
            match self.current {
                c if c == '-' as i32 => {
                    self.next_char();
                    if self.current != '-' as i32 {
                        return Ok('-' as i32);
                    }
                    // else is a comment
                    self.next_char();
                    if self.current == '[' as i32 {
                        let sep = self.skip_sep();
                        self.buff.clear(); // 'skip_sep' may dirty the buffer
                        if sep >= 0 {
                            self.read_long_string(false, sep)?; // long comment
                            self.buff.clear();
                            continue;
                        }
                    }
                    // else short comment
                    while !self.curr_is_newline() && self.current != EOZ {
                        self.next_char();
                    }
                    continue;
                }
                c if c == '[' as i32 => {
                    let sep = self.skip_sep();
                    if sep >= 0 {
                        token.ts = self.read_long_string(true, sep)?;
                        return Ok(TK_STRING);
                    } else if sep == -1 {
                        return Ok('[' as i32);
                    } else {
                        return Err(self.lexerror("invalid long string delimiter", TK_STRING));
                    }
                }
                c if c == '=' as i32 => {
                    self.next_char();
                    if self.current != '=' as i32 {
                        return Ok('=' as i32);
                    }
                    self.next_char();
                    return Ok(TK_EQ);
                }
                c if c == '<' as i32 => {
                    self.next_char();
                    if self.current != '=' as i32 {
                        return Ok('<' as i32);
                    }
                    self.next_char();
                    return Ok(TK_LE);
                }
                c if c == '>' as i32 => {
                    self.next_char();
                    if self.current != '=' as i32 {
                        return Ok('>' as i32);
                    }
                    self.next_char();
                    return Ok(TK_GE);
                }
                c if c == '~' as i32 => {
                    self.next_char();
                    if self.current != '=' as i32 {
                        return Ok('~' as i32);
                    }
                    self.next_char();
                    return Ok(TK_NE);
                }
                c if c == '"' as i32 || c == '\'' as i32 => {
                    self.read_string(c, token)?;
                    return Ok(TK_STRING);
                }
                c if c == '.' as i32 => {
                    self.save_and_next();
                    if self.check_next(".") {
                        if self.check_next(".") {
                            return Ok(TK_DOTS); // ...
                        }
                        return Ok(TK_CONCAT); // ..
                    } else if !is_digit(self.current) {
                        return Ok('.' as i32);
                    } else {
                        self.read_numeral(token)?;
                        return Ok(TK_NUMBER);
                    }
                }
                EOZ => return Ok(TK_EOS),
                c => {
                    if is_space(c) {
                        debug_assert!(!self.curr_is_newline());
                        self.next_char();
                        continue;
                    } else if is_digit(c) {
                        self.read_numeral(token)?;
                        return Ok(TK_NUMBER);
                    } else if is_alpha(c) || c == '_' as i32 {
                        // identifier or reserved word
                        loop {
                            self.save_and_next();
                            if !(is_alnum(self.current) || self.current == '_' as i32) {
                                break;
                            }
                        }
                        let ts = self.newstring(0, self.buff.len());
                        if let Some(reserved) = reserved(&ts) {
                            return Ok(reserved);
                        }
                        token.ts = Some(ts);
                        return Ok(TK_NAME);
                    } else {
                        self.next_char();
                        return Ok(c); // single-char tokens (+ - / ...)
                    }
                }
            }
        }
    }

    pub(crate) fn next(&mut self) -> Result<(), CompileError> {
        self.lastline = self.linenumber;
        if self.lookahead.token != TK_EOS {
            // is there a look-ahead token?
            self.t = self.lookahead.clone(); // Token.set copies both semantic slots
            self.lookahead.token = TK_EOS; // and discharge it
        } else {
            let mut token = std::mem::take(&mut self.t);
            token.token = self.llex(&mut token)?;
            self.t = token;
        }
        Ok(())
    }

    pub(crate) fn lookahead(&mut self) -> Result<(), CompileError> {
        debug_assert!(self.lookahead.token == TK_EOS);
        let mut token = std::mem::take(&mut self.lookahead);
        token.token = self.llex(&mut token)?;
        self.lookahead = token;
        Ok(())
    }
}
