use std::io::{Cursor, Read};

use super::ebml::{read_signed_vint, read_unsigned_vint};
use super::{MkvError, MkvResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lacing {
    None,
    Xiph,
    FixedSize,
    Ebml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSlice {
    pub offset: usize,
    pub size: usize,
}

#[derive(Debug, Clone)]
pub struct ParsedBlock<'a> {
    pub track_number: u32,
    pub relative_timestamp: i16,
    pub flags: u8,
    pub lacing: Lacing,
    pub frames: Vec<FrameSlice>,
    pub data: &'a [u8],
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameSpan {
    pub offset: u64,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct BlockStructure {
    pub track_number: u32,
    pub relative_timestamp: i16,
    pub flags: u8,
    pub lacing: Lacing,
    pub frames: Vec<FrameSpan>,
}

pub fn parse_block(block: &[u8]) -> MkvResult<ParsedBlock<'_>> {
    let structure = parse_block_prefix(block, block.len() as u64)?
        .ok_or(MkvError::InvalidFormat("truncated block header"))?;

    let mut frames = Vec::with_capacity(structure.frames.len());
    for span in &structure.frames {
        let offset = usize::try_from(span.offset)
            .map_err(|_| MkvError::InvalidFormat("block frame offset is too large"))?;
        let size = usize::try_from(span.size)
            .map_err(|_| MkvError::InvalidFormat("block frame size is too large"))?;
        let end = offset
            .checked_add(size)
            .ok_or(MkvError::InvalidFormat("block frame range overflow"))?;
        if end > block.len() {
            return Err(MkvError::InvalidFormat("laced frame exceeds block"));
        }
        frames.push(FrameSlice { offset, size });
    }

    Ok(ParsedBlock {
        track_number: structure.track_number,
        relative_timestamp: structure.relative_timestamp,
        flags: structure.flags,
        lacing: structure.lacing,
        frames,
        data: block,
    })
}

pub(crate) fn parse_block_prefix(
    prefix: &[u8],
    block_size: u64,
) -> MkvResult<Option<BlockStructure>> {
    let mut cursor = Cursor::new(prefix);

    let Some(track_number) = opt(read_unsigned_vint(&mut cursor))? else {
        return Ok(None);
    };
    let track_number = u32::try_from(track_number)
        .map_err(|_| MkvError::InvalidFormat("block track number is too large"))?;

    let Some(relative_timestamp) = opt(read_be_u16(&mut cursor))? else {
        return Ok(None);
    };
    let Some(flags) = opt(read_u8(&mut cursor))? else {
        return Ok(None);
    };

    let lacing = match (flags >> 1) & 0b11 {
        0b00 => Lacing::None,
        0b01 => Lacing::Xiph,
        0b10 => Lacing::FixedSize,
        0b11 => Lacing::Ebml,
        _ => unreachable!(),
    };

    let frames = match lacing {
        Lacing::None => {
            let payload_start = cursor.position();
            let size = block_size
                .checked_sub(payload_start)
                .ok_or(MkvError::InvalidFormat("block header is larger than block"))?;
            vec![FrameSpan {
                offset: payload_start,
                size,
            }]
        }
        Lacing::Xiph | Lacing::Ebml => {
            let Some(count_minus_one) = opt(read_u8(&mut cursor))? else {
                return Ok(None);
            };
            let frame_count = usize::from(count_minus_one) + 1;

            let sizes = match lacing {
                Lacing::Xiph => match read_xiph_sizes(&mut cursor, frame_count - 1)? {
                    Some(sizes) => sizes,
                    None => return Ok(None),
                },
                Lacing::Ebml => match read_ebml_sizes(&mut cursor, frame_count - 1)? {
                    Some(sizes) => sizes,
                    None => return Ok(None),
                },
                _ => unreachable!(),
            };

            let payload_start = cursor.position();
            let payload_size = block_size
                .checked_sub(payload_start)
                .ok_or(MkvError::InvalidFormat("block header is larger than block"))?;

            let stored_size = sizes
                .iter()
                .try_fold(0u64, |acc, &size| acc.checked_add(size));
            let stored_size =
                stored_size.ok_or(MkvError::InvalidFormat("total laced frame size overflow"))?;
            if stored_size > payload_size {
                return Err(MkvError::InvalidFormat(
                    "total laced frame size exceeds block",
                ));
            }

            let mut spans = Vec::with_capacity(frame_count);
            let mut offset = payload_start;
            for size in sizes {
                spans.push(FrameSpan { offset, size });
                offset += size;
            }
            spans.push(FrameSpan {
                offset,
                size: payload_size - stored_size,
            });
            spans
        }
        Lacing::FixedSize => {
            let Some(count_minus_one) = opt(read_u8(&mut cursor))? else {
                return Ok(None);
            };
            let frame_count = usize::from(count_minus_one) + 1;

            let payload_start = cursor.position();
            let payload_size = block_size
                .checked_sub(payload_start)
                .ok_or(MkvError::InvalidFormat("block header is larger than block"))?;

            let frame_count_u64 = frame_count as u64;
            if payload_size % frame_count_u64 != 0 {
                return Err(MkvError::InvalidFormat(
                    "fixed-size laced block is not evenly divisible",
                ));
            }
            let frame_size = payload_size / frame_count_u64;

            (0..frame_count)
                .map(|i| FrameSpan {
                    offset: payload_start + i as u64 * frame_size,
                    size: frame_size,
                })
                .collect()
        }
    };

    for span in &frames {
        let end = span
            .offset
            .checked_add(span.size)
            .ok_or(MkvError::InvalidFormat("frame range overflow"))?;
        if end > block_size {
            return Err(MkvError::InvalidFormat("laced frame exceeds block"));
        }
    }

    Ok(Some(BlockStructure {
        track_number,
        relative_timestamp,
        flags,
        lacing,
        frames,
    }))
}

fn read_xiph_sizes<R: Read>(reader: &mut R, count: usize) -> MkvResult<Option<Vec<u64>>> {
    let mut sizes = Vec::with_capacity(count);
    let mut prefixes = 0u64;

    while sizes.len() < count {
        let Some(byte) = opt(read_u8(reader))? else {
            return Ok(None);
        };
        let byte = u64::from(byte);

        if byte == 255 {
            prefixes = prefixes
                .checked_add(1)
                .ok_or(MkvError::InvalidFormat("Xiph lace size overflow"))?;
        } else {
            let size = prefixes
                .checked_mul(255)
                .and_then(|prefix| prefix.checked_add(byte))
                .ok_or(MkvError::InvalidFormat("Xiph lace size overflow"))?;
            sizes.push(size);
            prefixes = 0;
        }
    }

    Ok(Some(sizes))
}

fn read_ebml_sizes<R: Read>(reader: &mut R, count: usize) -> MkvResult<Option<Vec<u64>>> {
    let mut sizes: Vec<u64> = Vec::with_capacity(count);

    for _ in 0..count {
        if let Some(last) = sizes.last().copied() {
            let Some(delta) = opt(read_signed_vint(reader))? else {
                return Ok(None);
            };
            let Some(size) = last.checked_add_signed(delta) else {
                return Err(MkvError::InvalidFormat("EBML lace size is invalid"));
            };
            sizes.push(size);
        } else {
            let Some(size) = opt(read_unsigned_vint(reader))? else {
                return Ok(None);
            };
            sizes.push(size);
        }
    }

    Ok(Some(sizes))
}

fn opt<T>(result: MkvResult<T>) -> MkvResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(MkvError::UnexpectedEof) => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_u8<R: Read>(reader: &mut R) -> MkvResult<u8> {
    let mut byte = [0u8; 1];
    reader.read_exact(&mut byte)?;
    Ok(byte[0])
}

fn read_be_u16<R: Read>(reader: &mut R) -> MkvResult<i16> {
    let mut bytes = [0u8; 2];
    reader.read_exact(&mut bytes)?;
    Ok(i16::from_be_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vint(value: u64) -> Vec<u8> {
        for len in 1..=8u8 {
            let max = (1u64 << (u32::from(len) * 7)) - 1;
            if value < max {
                let encoded = value | (1u64 << (u32::from(len) * 7));
                return encoded.to_be_bytes()[8 - usize::from(len)..].to_vec();
            }
        }
        unreachable!()
    }

    fn block(track: u64, rel: i16, flags: u8, body: &[u8]) -> Vec<u8> {
        let mut data = vint(track);
        data.extend_from_slice(&rel.to_be_bytes());
        data.push(flags);
        data.extend_from_slice(body);
        data
    }

    #[test]
    fn parses_a_block_without_lacing() {
        let data = block(1, -5, 0x80, &[1, 2, 3, 4]);
        let parsed = parse_block(&data).unwrap();

        assert_eq!(parsed.track_number, 1);
        assert_eq!(parsed.relative_timestamp, -5);
        assert_eq!(parsed.flags, 0x80);
        assert_eq!(parsed.lacing, Lacing::None);
        assert_eq!(parsed.frames.len(), 1);
        assert_eq!(
            &data[parsed.frames[0].offset..][..parsed.frames[0].size],
            &[1, 2, 3, 4]
        );
    }

    #[test]
    fn parses_xiph_lacing() {
        let body = [
            2, 3, 4, b'a', b'a', b'a', b'b', b'b', b'b', b'b', b'c', b'c',
        ];
        let data = block(1, 0, 0b0000_0010, &body);
        let parsed = parse_block(&data).unwrap();

        assert_eq!(parsed.lacing, Lacing::Xiph);
        assert_eq!(parsed.frames.len(), 3);
        let slices: Vec<_> = parsed
            .frames
            .iter()
            .map(|frame| &data[frame.offset..frame.offset + frame.size])
            .collect();
        assert_eq!(slices, vec![&b"aaa"[..], &b"bbbb"[..], &b"cc"[..]]);
    }

    #[test]
    fn parses_fixed_size_lacing() {
        let body = [2, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3];
        let data = block(1, 0, 0b0000_0100, &body);
        let parsed = parse_block(&data).unwrap();

        assert_eq!(parsed.lacing, Lacing::FixedSize);
        assert_eq!(parsed.frames.len(), 3);
        for frame in &parsed.frames {
            assert_eq!(frame.size, 4);
        }
    }

    #[test]
    fn parses_ebml_lacing() {
        let body = [
            2, 0x83, 0xC0, b'a', b'a', b'a', b'b', b'b', b'b', b'b', b'c', b'c',
        ];
        let data = block(1, 0, 0b0000_0110, &body);
        let parsed = parse_block(&data).unwrap();

        assert_eq!(parsed.lacing, Lacing::Ebml);
        assert_eq!(parsed.frames.len(), 3);
        let sizes: Vec<_> = parsed.frames.iter().map(|frame| frame.size).collect();
        assert_eq!(sizes, vec![3, 4, 2]);
    }

    #[test]
    fn rejects_lacing_that_exceeds_the_block() {
        let body = [1, 20, b'a'];
        let data = block(1, 0, 0b0000_0010, &body);
        assert!(parse_block(&data).is_err());
    }

    #[test]
    fn reports_truncated_headers() {
        let data = block(1, 0, 0b0000_0010, &[2]);
        assert!(parse_block(&data).is_err());
    }
}
