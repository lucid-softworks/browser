//! WOFF 1 stores each SFNT table separately, optionally compressed with zlib.
use std::borrow::Cow;

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn decode(data: &[u8]) -> Option<Vec<u8>> {
    let flavor = word(data, 4)?;
    let count = u16::from_be_bytes(data.get(12..14)?.try_into().ok()?) as usize;
    let size = word(data, 16)? as usize;
    // SFNT searchRange is a 16-bit byte count. Bound the aggregate
    // decompression budget before allocating any table.
    if !data.starts_with(b"wOFF")
        || word(data, 8)? as usize != data.len()
        || data[14..16] != [0, 0]
        || !(1..4096).contains(&count)
        || size > 64 * 1024 * 1024
        || flavor == u32::from_be_bytes(*b"ttcf")
    {
        return None;
    }
    let start = 44 + 20 * count;
    let mut remaining = size.checked_sub(12 + 16 * count)?;
    let mut entries = Vec::with_capacity(count);
    let mut previous = None;
    for entry in data.get(44..start)?.as_chunks::<20>().0 {
        let tag: [u8; 4] = entry[..4].try_into().ok()?;
        let offset = word(entry, 4)? as usize;
        let stored = word(entry, 8)? as usize;
        let original = word(entry, 12)? as usize;
        if previous.is_some_and(|prev| prev >= tag) || stored > original || original > remaining {
            return None;
        }
        remaining = remaining.checked_sub(original.next_multiple_of(4))?;
        previous = Some(tag);
        entries.push((offset, stored, original, tag));
    }
    if remaining != 0 {
        return None;
    }

    // Directory order is by tag. Physical order determines the SFNT offsets.
    entries.sort_unstable();
    let mut cursor = start;
    let mut tables = Vec::with_capacity(count);
    for (offset, stored, original, tag) in entries {
        if offset != cursor {
            return None;
        }
        let input = data.get(offset..offset.checked_add(stored)?)?;
        cursor = offset.checked_add(stored.next_multiple_of(4))?;
        let bytes = if stored == original {
            Cow::Borrowed(input)
        } else {
            let mut output = vec![0; original];
            let mut z = flate2::Decompress::new(true);
            let status = z
                .decompress(input, &mut output, flate2::FlushDecompress::Finish)
                .ok()?;
            if status != flate2::Status::StreamEnd
                || z.total_in() != stored as u64
                || z.total_out() != original as u64
            {
                return None;
            }
            Cow::Owned(output)
        };
        tables.push((tag, bytes));
    }
    let refs: Vec<_> = tables
        .iter()
        .map(|(tag, bytes)| (*tag, bytes.as_ref()))
        .collect();
    Some(crate::woff2::assemble_sfnt(flavor, &refs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture() -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&[42; 512]).unwrap();
        let compressed = z.finish().unwrap();
        let mut data = vec![0; 84];
        data[..8].copy_from_slice(b"wOFFOTTO");
        data[12..14].copy_from_slice(&2u16.to_be_bytes());
        data[16..20].copy_from_slice(&560u32.to_be_bytes());
        // Put the raw table first on disk, second in the directory.
        data[44..48].copy_from_slice(b"AAAA");
        data[48..52].copy_from_slice(&88u32.to_be_bytes());
        data[52..56].copy_from_slice(&(compressed.len() as u32).to_be_bytes());
        data[56..60].copy_from_slice(&512u32.to_be_bytes());
        data[64..68].copy_from_slice(b"BBBB");
        data[68..72].copy_from_slice(&84u32.to_be_bytes());
        data[72..76].copy_from_slice(&3u32.to_be_bytes());
        data[76..80].copy_from_slice(&3u32.to_be_bytes());
        data.extend_from_slice(b"abc\0");
        data.extend_from_slice(&compressed);
        data.resize(data.len().next_multiple_of(4), 0);
        let len = data.len() as u32;
        data[8..12].copy_from_slice(&len.to_be_bytes());
        data
    }

    #[test]
    fn mixed_tables_keep_physical_order_and_padding() {
        let result = decode(&fixture()).unwrap();
        assert_eq!(&result[..4], b"OTTO");
        assert_eq!(word(&result, 20), Some(48));
        assert_eq!(word(&result, 36), Some(44));
        assert_eq!(&result[44..48], b"abc\0");
        assert_eq!(&result[48..], &[42; 512]);
    }

    #[test]
    fn invalid_sources_allow_fallback() {
        let data = fixture();
        for end in 0..data.len() {
            assert!(decode(&data[..end]).is_none());
        }
        for (at, value) in [
            (16, u32::MAX),
            (48, 84),
            (52, 513),
            (56, 511),
            (64, 0),
            (88, 0),
        ] {
            let mut bad = data.clone();
            bad[at..at + 4].copy_from_slice(&value.to_be_bytes());
            assert!(decode(&bad).is_none(), "offset {at}");
        }
    }
}
