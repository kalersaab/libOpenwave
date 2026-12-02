//! Minimal EBML primitives used by the Matroska demuxer.
//!
//! Only the subset required to traverse a Matroska document is implemented:
//! element IDs, variable-size integers, and the common scalar payload types.

use std::io::{Read, Seek, SeekFrom};

use super::{MkvError, MkvResult};

/// Header describing a single EBML element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementHeader {
    /// Element ID (the marker bits are preserved, as in RFC 8794).
    pub id: u32,
    /// Size of the element payload, or `None` for an unknown-size element.
    pub data_size: Option<u64>,
    /// Absolute position of the first byte of the element header.
    pub pos: u64,
    /// Total size of the element header in bytes (1-12).
    pub header_size: u8,
}

impl ElementHeader {
    /// Absolute position of the first payload byte.
    pub fn data_pos(&self) -> u64 {
        self.pos.saturating_add(u64::from(self.header_size))
    }

    /// Absolute position one byte past the end of the element, if known.
    pub fn end(&self) -> Option<u64> {
        self.data_size
            .map(|size| self.data_pos().saturating_add(size))
    }

    /// Returns `true` when the element has an unknown payload size.
    pub fn is_unknown_size(&self) -> bool {
        self.data_size.is_none()
    }
}

/// Read an EBML element ID.
///
/// IDs are variable-size integers whose marker bit is *not* stripped. Matroska
/// restricts IDs to at most four bytes.
pub fn read_element_id<R: Read>(reader: &mut R) -> MkvResult<(u32, u8)> {
    let first = read_byte(reader)?;
    if first == 0 {
        return Err(MkvError::InvalidEbml("element ID has invalid length"));
    }

    let len = first.leading_zeros() as u8 + 1;
    if len > 4 {
        return Err(MkvError::InvalidEbml("element ID is longer than 4 bytes"));
    }

    let mut id = u32::from(first);
    for _ in 1..len {
        id = (id << 8) | u32::from(read_byte(reader)?);
    }

    Ok((id, len))
}

/// Read a variable-size unsigned integer and return its value and byte length.
///
/// The VINT marker bit is cleared from the returned value.
pub fn read_vint<R: Read>(reader: &mut R) -> MkvResult<(u64, u8)> {
    let first = read_byte(reader)?;
    if first == 0 {
        return Err(MkvError::InvalidEbml("variable integer has invalid length"));
    }

    let len = first.leading_zeros() as u8 + 1;
    if len > 8 {
        return Err(MkvError::InvalidEbml(
            "variable integer is longer than 8 bytes",
        ));
    }

    let marker_width = 8 - u32::from(len);
    let mask = (1u64 << marker_width) - 1;
    let mut value = u64::from(first) & mask;

    for _ in 1..len {
        value = (value << 8) | u64::from(read_byte(reader)?);
    }

    Ok((value, len))
}

/// Read an unsigned variable-size integer.
pub fn read_unsigned_vint<R: Read>(reader: &mut R) -> MkvResult<u64> {
    Ok(read_vint(reader)?.0)
}

/// Read a signed variable-size integer.
pub fn read_signed_vint<R: Read>(reader: &mut R) -> MkvResult<i64> {
    let (value, len) = read_vint(reader)?;
    let half_range = (1i64 << (u32::from(len) * 7 - 1)) - 1;
    Ok(value as i64 - half_range)
}

/// Read an element header from the current reader position.
pub fn read_header<R: Read + Seek>(reader: &mut R) -> MkvResult<ElementHeader> {
    let pos = reader.stream_position()?;
    let (id, id_len) = read_element_id(reader)?;
    let (data_size, size_len) = read_data_size(reader)?;

    Ok(ElementHeader {
        id,
        data_size,
        pos,
        header_size: id_len + size_len,
    })
}

fn read_data_size<R: Read>(reader: &mut R) -> MkvResult<(Option<u64>, u8)> {
    let (value, len) = read_vint(reader)?;
    // A VINT_DATA value with all data bits set means "unknown size".
    let all_ones = (1u64 << (u32::from(len) * 7)) - 1;

    if value == all_ones {
        Ok((None, len))
    } else {
        Ok((Some(value), len))
    }
}

/// Read an unsigned integer payload of `size` bytes.
pub fn read_uint<R: Read>(reader: &mut R, size: u64) -> MkvResult<u64> {
    if size > 8 {
        return Err(MkvError::InvalidEbml(
            "unsigned integer is longer than 8 bytes",
        ));
    }

    let mut buf = [0u8; 8];
    let start = 8 - size as usize;
    reader.read_exact(&mut buf[start..])?;
    Ok(u64::from_be_bytes(buf))
}

pub fn read_int<R: Read>(reader: &mut R, size: u64) -> MkvResult<i64> {
    if size > 8 {
        return Err(MkvError::InvalidEbml(
            "signed integer is longer than 8 bytes",
        ));
    }
    if size == 0 {
        return Ok(0);
    }

    let value = read_uint(reader, size)?;
    let shift = 64 - (size as u32 * 8);
    Ok(((value << shift) as i64) >> shift)
}

pub fn read_float<R: Read>(reader: &mut R, size: u64) -> MkvResult<f64> {
    match size {
        4 => {
            let mut buf = [0u8; 4];
            reader.read_exact(&mut buf)?;
            Ok(f64::from(f32::from_be_bytes(buf)))
        }
        8 => {
            let mut buf = [0u8; 8];
            reader.read_exact(&mut buf)?;
            Ok(f64::from_be_bytes(buf))
        }
        _ => Err(MkvError::InvalidEbml(
            "floating-point element is not 4 or 8 bytes",
        )),
    }
}

pub fn read_string<R: Read>(reader: &mut R, size: u64) -> MkvResult<String> {
    let data = read_binary(reader, size)?;
    let bytes = data.split(|b| *b == 0).next().unwrap_or(&data);
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

pub fn read_binary<R: Read>(reader: &mut R, size: u64) -> MkvResult<Vec<u8>> {
    let len =
        usize::try_from(size).map_err(|_| MkvError::InvalidEbml("binary element is too large"))?;
    let mut data = vec![0u8; len];
    reader.read_exact(&mut data)?;
    Ok(data)
}

pub fn skip_element<R: Read + Seek>(reader: &mut R, header: &ElementHeader) -> MkvResult<()> {
    match header.end() {
        Some(end) => {
            reader.seek(SeekFrom::Start(end))?;
            Ok(())
        }
        None => Err(MkvError::UnsupportedFeature(
            "cannot skip an unknown-size element",
        )),
    }
}

fn read_byte<R: Read>(reader: &mut R) -> MkvResult<u8> {
    let mut byte = [0u8; 1];
    reader.read_exact(&mut byte)?;
    Ok(byte[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_element_ids() {
        assert_eq!(
            read_element_id(&mut Cursor::new([0x82])).unwrap(),
            (0x82, 1)
        );
        assert_eq!(
            read_element_id(&mut Cursor::new([0x40, 0x02])).unwrap(),
            (0x4002, 2)
        );
        assert_eq!(
            read_element_id(&mut Cursor::new([0x20, 0x00, 0x02])).unwrap(),
            (0x200002, 3)
        );
        assert_eq!(
            read_element_id(&mut Cursor::new([0x10, 0x00, 0x00, 0x02])).unwrap(),
            (0x10000002, 4)
        );
    }

    #[test]
    fn reads_unsigned_vints() {
        assert_eq!(read_unsigned_vint(&mut Cursor::new([0x82])).unwrap(), 2);
        assert_eq!(
            read_unsigned_vint(&mut Cursor::new([0x40, 0x02])).unwrap(),
            2
        );
        assert_eq!(
            read_unsigned_vint(&mut Cursor::new([0x20, 0x00, 0x02])).unwrap(),
            2
        );
        assert_eq!(
            read_unsigned_vint(&mut Cursor::new([
                0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02
            ]))
            .unwrap(),
            2
        );
    }

    #[test]
    fn reads_signed_vints() {
        assert_eq!(read_signed_vint(&mut Cursor::new([0x80])).unwrap(), -63);
        assert_eq!(
            read_signed_vint(&mut Cursor::new([0x40, 0x00])).unwrap(),
            -8191
        );
        assert_eq!(read_signed_vint(&mut Cursor::new([0xC0])).unwrap(), 1);
    }

    #[test]
    fn reads_headers_and_unknown_sizes() {
        let mut data = Cursor::new([0xA3, 0xFF]);
        let header = read_header(&mut data).unwrap();
        assert_eq!(header.id, 0xA3);
        assert_eq!(header.data_size, None);
        assert_eq!(header.header_size, 2);
        assert_eq!(header.data_pos(), 2);

        let mut data = Cursor::new([0xA3, 0x83, 1, 2, 3]);
        let header = read_header(&mut data).unwrap();
        assert_eq!(header.id, 0xA3);
        assert_eq!(header.data_size, Some(3));
        assert_eq!(header.end(), Some(5));
    }

    #[test]
    fn reads_scalars() {
        assert_eq!(read_uint(&mut Cursor::new([0x01, 0x02]), 2).unwrap(), 258);
        assert_eq!(read_int(&mut Cursor::new([0xFF]), 1).unwrap(), -1);
        assert_eq!(read_int(&mut Cursor::new([0xFE]), 1).unwrap(), -2);
        assert_eq!(
            read_float(&mut Cursor::new(1.5f64.to_be_bytes()), 8).unwrap(),
            1.5
        );
        assert_eq!(
            read_string(&mut Cursor::new(b"matroska\0"), 9).unwrap(),
            "matroska"
        );
        assert_eq!(
            read_binary(&mut Cursor::new([1, 2, 3]), 3).unwrap(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn rejects_invalid_id_lengths() {
        assert!(read_element_id(&mut Cursor::new([0x08])).is_err());
        assert!(read_element_id(&mut Cursor::new([0x00])).is_err());
    }
}
