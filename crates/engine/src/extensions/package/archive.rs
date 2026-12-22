//! Read a single-disk, non-ZIP64 package in memory. No paths are extracted.
//! The input is capped at 32 MiB by Package::open. Check each member's output
//! against the caller's remaining budget before starting decompression.
use std::{collections::BTreeMap, io::Read, ops::Range};

pub(super) struct Archive {
    bytes: Vec<u8>,
    entries: BTreeMap<String, Member>,
}

struct Member {
    range: Range<usize>,
    deflated: bool,
    size: usize,
    crc: u32,
}

// Only used on fixed-size headers after checking their full length.
fn short(header: &[u8], offset: usize) -> usize {
    u16::from_le_bytes(header[offset..offset + 2].try_into().unwrap()) as usize
}
fn word(header: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap())
}

impl Archive {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        let end = bytes
            .windows(22)
            .enumerate()
            .rev()
            .take(65536)
            .find_map(|(i, h)| {
                (h.starts_with(b"PK\x05\x06") && i + 22 + short(h, 20) == bytes.len()).then_some(i)
            })?;
        let footer = &bytes[end..];
        let count = short(footer, 10);
        let offset = word(footer, 16) as usize;
        if word(footer, 4) != 0
            || short(footer, 8) != count
            || count > 16384
            || offset.checked_add(word(footer, 12) as usize)? != end
        {
            return None;
        }
        let files = bytes.get(..offset)?;
        let mut directory = bytes.get(offset..end)?;
        let mut entries = BTreeMap::new();
        for _ in 0..count {
            let h = directory.get(..46)?;
            let flags = short(h, 8);
            let method = short(h, 10);
            // DEFLATE options, data descriptor and UTF-8 names only.
            if !h.starts_with(b"PK\x01\x02")
                || flags & !0x80e != 0
                || !matches!(method, 0 | 8)
                || short(h, 34) != 0
            {
                return None;
            }
            let n = short(h, 28);
            let name = std::str::from_utf8(directory.get(46..46 + n)?).ok()?;
            if name.is_empty()
                || name.contains(['\0', '\\', ':'])
                || name
                    .strip_suffix('/')
                    .unwrap_or(name)
                    .split('/')
                    .any(|s| matches!(s, "" | "." | ".."))
            {
                return None;
            }
            let start = word(h, 42) as usize;
            let file = files.get(start..)?;
            let local = file.get(..30)?;
            if !local.starts_with(b"PK\x03\x04")
                || short(local, 6) != flags
                || short(local, 8) != method
                || short(local, 26) != n
                || file.get(30..30 + n)? != name.as_bytes()
                || (flags & 8 == 0 && local[14..26] != h[16..28])
            {
                return None;
            }
            let data = start + 30 + n + short(local, 28);
            let range = data..data.checked_add(word(h, 20) as usize)?;
            files.get(range.clone())?;
            let entry = Member {
                range,
                deflated: method == 8,
                size: word(h, 24) as usize,
                crc: word(h, 16),
            };
            if entries.insert(name.to_owned(), entry).is_some() {
                return None;
            }
            directory = directory.get(46 + n + short(h, 30) + short(h, 32)..)?;
        }
        if !directory.is_empty() {
            return None;
        }
        Some(Self {
            bytes: bytes.to_vec(),
            entries,
        })
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }
    pub(super) fn file_names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }
    pub(super) fn read(&self, name: &str, budget: u64) -> Result<Vec<u8>, String> {
        let member = self
            .entries
            .get(name)
            .ok_or_else(|| format!("Missing {name}"))?;
        if member.size as u64 > budget {
            return Err(format!("{name} exceeds the read limit"));
        }
        let data = &self.bytes[member.range.clone()];
        let mut out = Vec::new();
        if member.deflated {
            let mut decoder = flate2::bufread::DeflateDecoder::new(data);
            decoder
                .by_ref()
                .take(member.size as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| e.to_string())?;
            if decoder.total_in() != data.len() as u64 {
                return Err(format!("Invalid compressed data in {name}"));
            }
        } else if data.len() == member.size {
            out.extend_from_slice(data);
        } else {
            return Err(format!("Invalid stored size in {name}"));
        }
        if out.len() != member.size || crc32fast::hash(&out) != member.crc {
            return Err(format!("Corrupt ZIP entry {name}"));
        }
        Ok(out)
    }
}
