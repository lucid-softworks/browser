//! Verified, read-only retrieval of immutable IPFS content from an explicit peer.
mod bitswap;
mod ipns;

use cid::Cid;
use rust_unixfs::{
    dir::{describe, NodeDescription},
    file::visit::IdleFileVisit,
    MaybeResolved,
};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_BLOCK: usize = 2 * 1024 * 1024;
const MAX_FILE: usize = 16 * 1024 * 1024;
const MAX_BLOCKS: usize = 64;
const RAW: u64 = 0x55;
const DAG_PB: u64 = 0x70;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Peer,
    Timeout,
    Missing,
    Integrity,
    Limit,
    Unsupported,
}
type Result<T> = std::result::Result<T, Error>;

pub struct File {
    pub root: Cid,
    pub bytes: Vec<u8>,
    pub directory_index: bool,
}

struct Reader<'a> {
    peer: &'a str,
    cache: Option<&'a Path>,
    left: usize,
    deadline: Instant,
}

// Fixed slots bound disk usage to 128 MiB without scanning a shared cache or
// maintaining an eviction index. Collisions are misses, never trusted hits.
fn slot(dir: &Path, cid: &Cid) -> PathBuf {
    dir.join("ipfs-v1")
        .join(format!("{:02x}.block", cid.hash().digest()[0] % 64))
}

fn store(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.persist(path)?;
    Ok(())
}

fn verified(cid: &Cid, data: &[u8]) -> bool {
    data.len() <= MAX_BLOCK && Sha256::digest(data).as_slice() == cid.hash().digest()
}

impl Reader<'_> {
    async fn block(&mut self, cid: &Cid) -> Result<Vec<u8>> {
        if Instant::now() >= self.deadline {
            return Err(Error::Timeout);
        }
        self.left = self.left.checked_sub(1).ok_or(Error::Limit)?;
        if !matches!(cid.codec(), RAW | DAG_PB)
            || cid.hash().code() != 0x12
            || cid.hash().size() != 32
        {
            return Err(Error::Unsupported);
        }
        let path = self.cache.map(|dir| slot(dir, cid));
        if let Some(file) = path.as_ref().and_then(|p| std::fs::File::open(p).ok()) {
            let mut data = Vec::new();
            if file
                .take(MAX_BLOCK as u64 + 1)
                .read_to_end(&mut data)
                .is_ok()
                && verified(cid, &data)
            {
                return Ok(data);
            }
        }
        if self.peer == "offline" {
            return Err(Error::Missing);
        }
        let data = bitswap::fetch(self.peer, cid).await?;
        if !verified(cid, &data) {
            return Err(Error::Integrity);
        }
        if let Some(path) = path {
            let _ = store(&path, &data);
        }
        Ok(data)
    }

    async fn child(&mut self, block: &[u8], name: &str) -> Result<Cid> {
        let mut lookup =
            rust_unixfs::resolve(block, name, &mut None).map_err(|_| Error::Unsupported)?;
        loop {
            match lookup {
                MaybeResolved::Found(cid) => return Ok(cid),
                MaybeResolved::NotFound => return Err(Error::Missing),
                MaybeResolved::NeedToLoadMore(walk) => {
                    let data = self.block(walk.pending_links().0).await?;
                    lookup = walk
                        .continue_walk(&data, &mut None)
                        .map_err(|_| Error::Unsupported)?;
                }
            }
        }
    }

    async fn read(&mut self, mut cid: Cid, path: &str) -> Result<File> {
        if cid.codec() == 0x72 {
            cid = ipns::resolve(self.peer, self.cache, &cid).await?;
        }
        let root = cid;
        let mut block = self.block(&cid).await?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let name = percent_encoding::percent_decode_str(part)
                .decode_utf8()
                .map_err(|_| Error::Missing)?;
            if cid.codec() != DAG_PB
                || matches!(name.as_ref(), "." | "..")
                || name.contains(['/', '\0'])
            {
                return Err(Error::Missing);
            }
            cid = self.child(&block, &name).await?;
            block = self.block(&cid).await?;
        }
        let directory_index = cid.codec() == DAG_PB
            && matches!(
                describe(&block),
                NodeDescription::Directory { .. } | NodeDescription::HamtShard { .. }
            );
        if directory_index {
            cid = self.child(&block, "index.html").await?;
            block = self.block(&cid).await?;
        }
        if cid.codec() == RAW {
            return Ok(File {
                root,
                bytes: block,
                directory_index,
            });
        }
        let (first, size, _, mut next) = IdleFileVisit::default()
            .start(&block)
            .map_err(|_| Error::Unsupported)?;
        if size > MAX_FILE as u64 || first.len() as u64 > size {
            return Err(Error::Limit);
        }
        let mut bytes = first.to_vec();
        while let Some(visit) = next {
            let data = self.block(visit.pending_links().0).await?;
            let (chunk, rest) = visit
                .continue_walk(&data, &mut None)
                .map_err(|_| Error::Integrity)?;
            if (bytes.len() + chunk.len()) as u64 > size {
                return Err(Error::Integrity);
            }
            bytes.extend_from_slice(chunk);
            next = rest;
        }
        if bytes.len() as u64 != size {
            return Err(Error::Integrity);
        }
        Ok(File {
            root,
            bytes,
            directory_index,
        })
    }
}

/// Fetch a complete resource before exposing any bytes to the renderer.
pub fn get(
    peer: &str,
    cache: Option<&Path>,
    root: Cid,
    path: &str,
    deadline: Option<Instant>,
) -> Result<File> {
    let limit = Instant::now() + Duration::from_secs(15);
    let deadline = deadline.unwrap_or(limit).min(limit);
    let mut reader = Reader {
        peer,
        cache,
        left: MAX_BLOCKS,
        deadline,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Peer)?;
    runtime.block_on(async {
        tokio::time::timeout_at(deadline.into(), reader.read(root, path))
            .await
            .map_err(|_| Error::Timeout)?
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_unixfs::file::adder::{Chunker, FileAdder};

    #[test]
    fn multi_block_file_requires_every_verified_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let mut adder = FileAdder::builder().with_chunker(Chunker::Size(16)).build();
        let content = b"verified file split across two";
        let mut rest = content.as_slice();
        let mut blocks = vec![];
        while !rest.is_empty() {
            let (ready, used) = adder.push(rest);
            blocks.extend(ready);
            rest = &rest[used..];
        }
        blocks.extend(adder.finish());
        let root = blocks.last().unwrap().0;
        assert_eq!(blocks.len(), 3);
        for (id, data) in &blocks {
            store(&slot(dir.path(), id), data).unwrap();
        }
        let read =
            |deadline| get("offline", Some(dir.path()), root, "/", deadline).map(|f| f.bytes);
        assert_eq!(read(None).unwrap(), content);
        assert_eq!(read(Some(Instant::now())), Err(Error::Timeout));
        std::fs::remove_file(slot(dir.path(), &blocks[1].0)).unwrap();
        assert_eq!(read(None), Err(Error::Missing));
    }
}
