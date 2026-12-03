//! Lua 5.1 binary chunks, as Kahlua2's `Prototype.loadByteCode` reads them and `Prototype.dump` writes them.
//!
//! A chunk's strings are Java modified UTF-8: Kahlua reads them with `DataInputStream.readUTF` and writes them
//! with `DataOutputStream.writeUTF`, so U+0000 arrives as `C0 80`, a character outside the basic plane arrives as
//! a surrogate pair of three bytes each, and the units read are exactly the units of a Java `String`.
//!
//! `load_binary` takes everything a chunk carries, the local variables and upvalue names included, which Kahlua
//! reads past and throws away. `dump` writes what Kahlua's `dump` writes and nothing else: big endian, a four byte
//! `size_t`, zero for the line range, and no local variables or upvalue names.
//!
//! Every malformed chunk comes back as a `CompileError`. The twelve header checks carry Kahlua's own wording,
//! since those are what a wrong file is named by; a length or count that no chunk could hold, which Kahlua lets
//! fall through to a Java `NegativeArraySizeException`, `ArrayIndexOutOfBoundsException` or `OutOfMemoryError`,
//! is named here instead. A prototype's name becomes an `Arc<str>`, as [`Proto::source`] holds it, so an unpaired
//! surrogate in a chunk's name is replaced; Kahlua keeps it, because its name is a Java `String`.

use std::sync::Arc;

use crate::CompileError;
use crate::proto::{Constant, LocalVar, Proto};

/// `loadAssert`: Kahlua raises `IOException("Could not load bytecode:" + message)`.
fn load_assert(c: bool, message: &str) -> Result<(), CompileError> {
    if c {
        Ok(())
    } else {
        Err(CompileError::new(format!("Could not load bytecode:{message}")))
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    little_endian: bool,
    size_t: usize,
}

impl<'a> Reader<'a> {
    /// `DataInputStream.read`, which gives -1 at the end of the stream rather than failing. The header checks
    /// read this way, so a short or wrong file is named by the check it fails, as it is in Kahlua.
    fn u8_or_eof(&mut self) -> i32 {
        match self.bytes.get(self.pos) {
            Some(&b) => {
                self.pos += 1;
                i32::from(b)
            }
            None => -1,
        }
    }

    /// A byte a prototype needs. Kahlua reads these with `read` too and carries the -1 into the prototype; this
    /// refuses the chunk instead.
    fn u8(&mut self) -> Result<u8, CompileError> {
        match self.bytes.get(self.pos) {
            Some(&b) => {
                self.pos += 1;
                Ok(b)
            }
            None => Err(CompileError::new(
                "Could not load bytecode:unexpected end of stream".to_string(),
            )),
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], CompileError> {
        if self.pos + n > self.bytes.len() {
            return Err(CompileError::new(
                "Could not load bytecode:unexpected end of stream".to_string(),
            ));
        }
        let slice = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    /// `toInt(in.readInt(), littleEndian)`
    fn int(&mut self) -> Result<i32, CompileError> {
        let b: [u8; 4] = self.take(4)?.try_into().expect("four bytes");
        Ok(if self.little_endian {
            i32::from_le_bytes(b)
        } else {
            i32::from_be_bytes(b)
        })
    }

    /// `toLong(in.readLong(), littleEndian)`
    fn long(&mut self) -> Result<i64, CompileError> {
        let b: [u8; 8] = self.take(8)?.try_into().expect("eight bytes");
        Ok(if self.little_endian {
            i64::from_le_bytes(b)
        } else {
            i64::from_be_bytes(b)
        })
    }

    /// A non-negative count, which Kahlua reads as a Java `int` and uses as an array length.
    fn count(&mut self) -> Result<usize, CompileError> {
        let n = self.int()?;
        if n < 0 {
            return Err(CompileError::new(format!(
                "Could not load bytecode:negative length {n}"
            )));
        }
        // A count larger than the remaining stream cannot be filled. Java's
        // reader reaches EOF while filling it, including after a short null name.
        load_assert(n as usize <= self.bytes.len() - self.pos, "unexpected end of stream")?;
        Ok(n as usize)
    }

    /// `readLuaString`: a `size_t` length including the trailing zero, then the modified UTF-8 bytes and that
    /// zero. A zero length means no string at all, which Kahlua represents as `null`.
    fn lua_string(&mut self) -> Result<Option<Arc<[u16]>>, CompileError> {
        let len: i64 = match self.size_t {
            4 => i64::from(self.int()?),
            8 => self.long()?,
            _ => {
                load_assert(false, "Bad string size")?;
                unreachable!()
            }
        };
        if len == 0 {
            return Ok(None);
        }
        let len = len - 1;
        // Kahlua hands the bytes to readUTF, whose length prefix is two bytes wide.
        load_assert((0..0x10000).contains(&len), &format!("Too long string:{len}"))?;
        let len = len as usize;
        let data = self.take(len + 1)?;
        load_assert(data[len] == 0, "String loading")?;
        Ok(Some(modified_utf8_to_units(&data[..len])?))
    }
}

/// `DataInputStream.readUTF`'s decoder, which Kahlua relies on for every string in a chunk.
fn modified_utf8_to_units(bytes: &[u8]) -> Result<Arc<[u16]>, CompileError> {
    let malformed = || CompileError::new("Could not load bytecode:malformed input".to_string());
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c >> 4 {
            0..=7 => {
                // 0xxxxxxx
                units.push(u16::from(c));
                i += 1;
            }
            12 | 13 => {
                // 110xxxxx 10xxxxxx
                if i + 1 >= bytes.len() {
                    return Err(malformed());
                }
                let c2 = bytes[i + 1];
                if c2 & 0xc0 != 0x80 {
                    return Err(malformed());
                }
                units.push((u16::from(c & 0x1f) << 6) | u16::from(c2 & 0x3f));
                i += 2;
            }
            14 => {
                // 1110xxxx 10xxxxxx 10xxxxxx
                if i + 2 >= bytes.len() {
                    return Err(malformed());
                }
                let (c2, c3) = (bytes[i + 1], bytes[i + 2]);
                if c2 & 0xc0 != 0x80 || c3 & 0xc0 != 0x80 {
                    return Err(malformed());
                }
                units.push((u16::from(c & 0x0f) << 12) | (u16::from(c2 & 0x3f) << 6) | u16::from(c3 & 0x3f));
                i += 3;
            }
            _ => return Err(malformed()),
        }
    }
    Ok(Arc::from(units))
}

/// `DataOutputStream.writeUTF`'s encoder, without the two byte length prefix `dumpString` strips off.
fn units_to_modified_utf8(units: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(units.len());
    for &u in units {
        match u {
            0x0001..=0x007f => bytes.push(u as u8),
            0x0000 | 0x0080..=0x07ff => {
                bytes.push(0xc0 | (u >> 6) as u8);
                bytes.push(0x80 | (u & 0x3f) as u8);
            }
            _ => {
                bytes.push(0xe0 | (u >> 12) as u8);
                bytes.push(0x80 | ((u >> 6) & 0x3f) as u8);
                bytes.push(0x80 | (u & 0x3f) as u8);
            }
        }
    }
    bytes
}

fn empty_units() -> Arc<[u16]> {
    Arc::from(&[] as &[u16])
}

fn read_proto(r: &mut Reader<'_>, parent_name: &Arc<[u16]>, origin: Option<&Arc<str>>) -> Result<Proto, CompileError> {
    let name = r.lua_string()?.unwrap_or_else(|| parent_name.clone());
    let source = origin
        .cloned()
        .unwrap_or_else(|| Arc::from(crate::lex::units_to_string(&name)));
    // Keep the decoded name, including a name inherited from a zero field. The host may
    // choose a different load origin later, independently of what the bytecode displays.

    let line_defined = r.int()? as u32;
    let last_line_defined = r.int()? as u32;

    let num_upvalues = r.u8()?;
    let num_params = r.u8()?;
    let is_vararg = r.u8()?;
    let max_stack_size = r.u8()?;

    let code_len = r.count()?;
    let mut code = Vec::with_capacity(code_len);
    for _ in 0..code_len {
        code.push(r.int()? as u32);
    }

    let constants_len = r.count()?;
    let mut constants = Vec::with_capacity(constants_len);
    for _ in 0..constants_len {
        constants.push(match r.u8()? {
            0 => Constant::Nil,
            1 => Constant::Bool(r.u8()? != 0),
            3 => Constant::Number(f64::from_bits(r.long()? as u64)),
            4 => match r.lua_string()? {
                Some(units) => Constant::String(units),
                // Kahlua stores a zero length string constant as null, which is a nil constant.
                None => Constant::Nil,
            },
            other => {
                return Err(CompileError::new(format!("unknown constant type: {other}")));
            }
        });
    }

    let protos_len = r.count()?;
    let mut protos = Vec::with_capacity(protos_len);
    for _ in 0..protos_len {
        protos.push(Arc::new(read_proto(r, &name, Some(&source))?));
    }

    // DEBUGGING INFORMATION
    let lines_len = r.count()?;
    let mut lines = Vec::with_capacity(lines_len);
    for _ in 0..lines_len {
        lines.push(r.int()? as u32);
    }

    let locals_len = r.count()?;
    let mut local_vars = Vec::with_capacity(locals_len);
    for _ in 0..locals_len {
        let name = r.lua_string()?.unwrap_or_else(empty_units);
        let start_pc = r.int()? as u32;
        let end_pc = r.int()? as u32;
        local_vars.push(LocalVar { name, start_pc, end_pc });
    }

    let upvalues_len = r.count()?;
    let mut upvalue_names = Vec::with_capacity(upvalues_len);
    for _ in 0..upvalues_len {
        upvalue_names.push(r.lua_string()?.unwrap_or_else(empty_units));
    }

    Ok(Proto {
        name: Some(Some(name)),
        source,
        line_defined,
        last_line_defined,
        num_upvalues,
        num_params,
        is_vararg: is_vararg & 2 != 0,
        max_stack_size,
        code,
        constants,
        protos,
        lines,
        local_vars,
        upvalue_names,
    })
}

/// Read a Lua 5.1 binary chunk, as Kahlua's `Prototype.loadByteCode` does. `chunk_name` stands in for the name of
/// a chunk whose main prototype carries none, which is what Kahlua passes as the outermost `parentName`.
pub fn load_binary(bytes: &[u8], chunk_name: &str) -> Result<Proto, CompileError> {
    let mut r = Reader {
        bytes,
        pos: 0,
        little_endian: false,
        size_t: 4,
    };

    // Read lua header
    load_assert(r.u8_or_eof() == 27, "Signature 1")?;
    load_assert(r.u8_or_eof() == i32::from(b'L'), "Signature 2")?;
    load_assert(r.u8_or_eof() == i32::from(b'u'), "Signature 3")?;
    load_assert(r.u8_or_eof() == i32::from(b'a'), "Signature 4")?;
    load_assert(r.u8_or_eof() == 0x51, "Version")?;
    load_assert(r.u8_or_eof() == 0, "Format")?;
    r.little_endian = r.u8_or_eof() == 1;
    load_assert(r.u8_or_eof() == 4, "Size int")?;
    let size_t = r.u8_or_eof();
    load_assert(size_t == 4 || size_t == 8, "Size t")?;
    r.size_t = size_t as usize;
    load_assert(r.u8_or_eof() == 4, "Size instr")?;
    load_assert(r.u8_or_eof() == 8, "Size number")?;
    load_assert(r.u8_or_eof() == 0, "Integral")?;

    read_proto(&mut r, &chunk_name.encode_utf16().collect(), None)
}

struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn u8(&mut self, b: u8) {
        self.bytes.push(b);
    }

    /// `DataOutputStream.writeInt`, which is big endian.
    fn int(&mut self, v: i32) {
        self.bytes.extend_from_slice(&v.to_be_bytes());
    }

    fn long(&mut self, v: i64) {
        self.bytes.extend_from_slice(&v.to_be_bytes());
    }

    /// `dumpString`: the modified UTF-8 bytes with a trailing zero, their count written as a four byte length.
    fn lua_string(&mut self, units: &[u16]) {
        let encoded = units_to_modified_utf8(units);
        self.int(encoded.len() as i32 + 1); // 1 extra for lua string storage spec
        self.bytes.extend_from_slice(&encoded);
        self.u8(0);
    }
}

fn dump_proto(w: &mut Writer, proto: &Proto) {
    match &proto.name {
        Some(Some(name)) => w.lua_string(name),
        // Both Java writers use writeShort(0) here, even though their readers consume size_t.
        Some(None) => w.bytes.extend([0, 0]),
        None => w.lua_string(&proto.source.encode_utf16().collect::<Vec<_>>()),
    }

    // Kahlua does not keep the line range, so it writes zeros.
    w.int(0);
    w.int(0);

    w.u8(proto.num_upvalues);
    w.u8(proto.num_params);
    w.u8(if proto.is_vararg { 2 } else { 0 });
    w.u8(proto.max_stack_size);

    w.int(proto.code.len() as i32);
    for &i in &proto.code {
        w.int(i as i32);
    }

    w.int(proto.constants.len() as i32);
    for k in &proto.constants {
        match k {
            Constant::Nil => w.u8(0),
            Constant::Bool(b) => {
                w.u8(1);
                w.u8(u8::from(*b));
            }
            Constant::Number(n) => {
                w.u8(3);
                w.long(n.to_bits() as i64);
            }
            Constant::String(s) => {
                w.u8(4);
                w.lua_string(s);
            }
        }
    }

    w.int(proto.protos.len() as i32);
    for child in &proto.protos {
        dump_proto(w, child);
    }

    // DEBUGGING INFORMATION
    w.int(proto.lines.len() as i32);
    for &line in &proto.lines {
        w.int(line as i32);
    }

    // Kahlua writes no local variables and no upvalue names.
    w.int(0);
    w.int(0);
}

/// Write a Lua 5.1 binary chunk, as Kahlua's `Prototype.dump` does: big endian, a four byte `size_t`, and only the
/// line table of the debug information.
///
/// A chunk cannot hold a string whose modified UTF-8 form is 65536 bytes or longer, because Kahlua reads one with
/// `DataInputStream.readUTF`, whose length is two bytes wide. Kahlua's `dump` refuses such a string, through the
/// `IOException` that `writeUTF` raises; this one writes the length it has, so the chunk is refused when it is
/// read instead of when it is written. [`load_binary`] names it: `Could not load bytecode:Too long string:<n>`.
pub fn dump(proto: &Proto) -> Vec<u8> {
    let mut w = Writer { bytes: Vec::new() };
    // signature
    w.u8(27);
    w.u8(b'L');
    w.u8(b'u');
    w.u8(b'a');
    w.u8(0x51); // version
    w.u8(0); // format
    w.u8(0); // 0 = big endian, 1 = little endian
    w.u8(4); // size of int
    w.u8(4); // size t
    w.u8(4); // size of instruction
    w.u8(8); // size of number
    w.u8(0); // integral
    dump_proto(&mut w, proto);
    w.bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modified_utf8_round_trips_every_shape_java_writes() {
        // A null character takes two bytes, a surrogate pair takes three bytes each.
        let cases: [&[u16]; 5] = [
            &[],
            &[b'h' as u16, b'i' as u16],
            &[0x0000],
            &[0x00e9, 0x07ff, 0x0800, 0xffff],
            &[0xd83d, 0xde00],
        ];
        for units in cases {
            let bytes = units_to_modified_utf8(units);
            assert_eq!(&*modified_utf8_to_units(&bytes).unwrap(), units);
        }
        assert_eq!(units_to_modified_utf8(&[0x0000]), vec![0xc0, 0x80]);
        assert_eq!(units_to_modified_utf8(&[0xd83d, 0xde00]).len(), 6);
    }

    #[test]
    fn a_malformed_string_in_a_chunk_is_refused() {
        assert!(modified_utf8_to_units(&[0xc8]).is_err());
        assert!(modified_utf8_to_units(&[0xff]).is_err());
        assert!(modified_utf8_to_units(&[0xe0, 0x80]).is_err());
    }
}
