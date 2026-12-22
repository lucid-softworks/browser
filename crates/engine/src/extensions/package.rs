//! Directory and archive boundary. ZIP members are never extracted to disk.
mod archive;
use archive::Archive;
use ring::{digest, signature};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const LIMIT: u64 = 32 * 1024 * 1024;

pub(super) struct Package {
    pub id: String,
    pub signed: bool,
    root: PathBuf,
    archive: Option<Archive>,
}

fn hash(data: &[u8]) -> [u8; 16] {
    digest::digest(&digest::SHA256, data).as_ref()[..16]
        .try_into()
        .unwrap()
}

impl Package {
    pub fn unpacked(&self) -> bool {
        self.archive.is_none()
    }
    pub fn open(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let mut key = hash(root.as_os_str().as_encoded_bytes());
        let mut archive = None;
        let mut signed = false;
        if root.is_file() {
            let mut bytes = Vec::new();
            fs::File::open(&root)
                .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
                .map_err(|e| e.to_string())?;
            if bytes.len() as u64 > LIMIT {
                return Err("package exceeds 32 MiB".into());
            }
            let zip = if bytes.starts_with(b"Cr24") {
                let (id, zip) =
                    verify_crx(&bytes).ok_or("invalid or unsupported CRX3 signature")?;
                key = id;
                signed = true;
                zip
            } else {
                if root
                    .extension()
                    .is_none_or(|s| !s.eq_ignore_ascii_case("zip"))
                    || !bytes.starts_with(b"PK")
                {
                    return Err("expected a directory, .zip, or signed CRX3".into());
                }
                &bytes[..]
            };
            archive = Some(Archive::parse(zip).ok_or("Invalid or unsupported ZIP archive")?);
        }
        let id = key
            .iter()
            .flat_map(|b| [b >> 4, b & 15])
            .map(|n| (b'a' + n) as char)
            .collect();
        Ok(Self {
            id,
            root,
            archive,
            signed,
        })
    }

    /// Merge per key in increasing order of preference, matching navigator.languages.
    pub fn messages(&self, default: &str) -> Result<serde_json::Value, String> {
        let mut remaining = 2 * 1024 * 1024;
        let mut messages = serde_json::Map::new();
        let locales: &[&str] = match default {
            "en" | "en_US" => &["en", "en_US"],
            _ => &[default, "en", "en_US"],
        };
        for &locale in locales {
            let name = format!("_locales/{locale}/messages.json");
            if locale != default
                && !self.archive.as_ref().map_or_else(
                    || self.root.join(&name).is_file(),
                    |zip| zip.contains(&name),
                )
            {
                continue;
            }
            let text = self.text(&name, &mut remaining)?;
            let catalog: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&text).map_err(|e| format!("Invalid {name}: {e}"))?;
            messages.extend(
                catalog
                    .into_iter()
                    .map(|(key, value)| (key.to_ascii_lowercase(), value)),
            );
        }
        Ok(messages.into())
    }

    pub fn text(&self, name: &str, remaining: &mut u64) -> Result<String, String> {
        String::from_utf8(self.bytes(name, remaining)?)
            .map_err(|_| format!("Expected UTF-8 in {name}"))
    }

    /// List just one level. A ZIP need not contain explicit directory members.
    pub fn directory(
        &self,
        path: &str,
    ) -> Result<std::collections::BTreeMap<String, bool>, String> {
        fn valid(name: &str) -> bool {
            !matches!(name, "" | "." | "..") && !name.contains(['\\', ':', '/', '\0'])
        }
        if !path.is_empty() && !path.split('/').all(valid) {
            return Err("Invalid directory path".into());
        }
        let mut items = std::collections::BTreeMap::new();
        let mut remaining = 2 * 1024 * 1024usize;
        let mut insert = |name: &str, dir: bool| -> Result<(), String> {
            if valid(name) && !items.contains_key(name) {
                remaining = remaining
                    .checked_sub(name.len() + 16)
                    .ok_or("Directory exceeds size limit")?;
                if items.len() >= 16384 {
                    return Err("Too many package entries".into());
                }
                items.insert(name.to_owned(), dir);
            }
            Ok(())
        };
        if let Some(archive) = &self.archive {
            let prefix = if path.is_empty() {
                String::new()
            } else {
                format!("{path}/")
            };
            for entry in archive.file_names().filter_map(|n| n.strip_prefix(&prefix)) {
                let (name, dir) = entry
                    .split_once('/')
                    .map_or((entry, false), |(name, _)| (name, true));
                insert(name, dir)?;
            }
        } else {
            let mut root = self.root.clone();
            for part in path.split('/').filter(|v| !v.is_empty()) {
                root.push(part);
                if !fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir()) {
                    return Err("Directory unavailable".into());
                }
            }
            let root = root.canonicalize().map_err(|e| e.to_string())?;
            if !root.starts_with(&self.root) {
                return Err("Outside package".into());
            }
            for item in fs::read_dir(root).map_err(|e| e.to_string())? {
                let item = item.map_err(|e| e.to_string())?;
                let kind = item.file_type().map_err(|e| e.to_string())?;
                if kind.is_dir() || kind.is_file() {
                    if let Some(name) = item.file_name().to_str() {
                        insert(name, kind.is_dir())?;
                    }
                }
            }
        }
        Ok(items)
    }

    pub fn bytes(&self, name: &str, remaining: &mut u64) -> Result<Vec<u8>, String> {
        let name = name.strip_prefix("./").unwrap_or(name);
        if name.is_empty()
            || name.contains(['\\', ':'])
            || Path::new(name)
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(format!("invalid extension path: {name}"));
        }
        let text = if let Some(archive) = &self.archive {
            archive.read(name, *remaining)?
        } else {
            let path = self
                .root
                .join(name)
                .canonicalize()
                .map_err(|e| format!("{name}: {e}"))?;
            if !path.starts_with(&self.root) || !path.is_file() {
                return Err(format!("not a file inside the extension: {name}"));
            }
            let mut data = Vec::new();
            fs::File::open(path)
                .and_then(|file| file.take(*remaining + 1).read_to_end(&mut data))
                .map_err(|e| e.to_string())?;
            data
        };
        *remaining = remaining
            .checked_sub(text.len() as u64)
            .ok_or("extension sources exceed 32 MiB")?;
        Ok(text)
    }
}

// CRX3 uses only length-delimited protobuf fields. Reject other encodings.
fn fields(mut input: &[u8]) -> Option<Vec<(usize, &[u8])>> {
    fn varint(input: &mut &[u8]) -> Option<usize> {
        let mut value = 0u32;
        for shift in (0..=28).step_by(7) {
            let (&byte, rest) = input.split_first()?;
            *input = rest;
            if shift == 28 && byte > 15 {
                return None;
            }
            value |= u32::from(byte & 127) << shift;
            if byte < 128 {
                return Some(value as usize);
            }
        }
        None
    }
    let mut fields = Vec::new();
    while !input.is_empty() {
        let tag = varint(&mut input)?;
        if tag & 7 != 2 || fields.len() >= 128 {
            return None;
        }
        let len = varint(&mut input)?;
        let (value, rest) = input.split_at_checked(len)?;
        fields.push((tag >> 3, value));
        input = rest;
    }
    Some(fields)
}

fn field<'a>(fields: &[(usize, &'a [u8])], number: usize) -> Option<&'a [u8]> {
    let mut values = fields.iter().filter(|(key, _)| *key == number);
    let value = values.next()?.1;
    values.next().is_none().then_some(value)
}

// Verify the developer signature over the exact signed header and archive.
// A developer signature binds an ID to bytes, it conveys no store approval.
fn verify_crx(bytes: &[u8]) -> Option<([u8; 16], &[u8])> {
    if !bytes.starts_with(b"Cr24\x03\0\0\0") {
        return None;
    }
    let size = u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?) as usize;
    if size > 1024 * 1024 {
        return None;
    }
    let (header, zip) = bytes[12..].split_at_checked(size)?;
    let header = fields(header)?;
    let signed = field(&header, 10000)?;
    let id: [u8; 16] = field(&fields(signed)?, 1)?.try_into().ok()?;
    let data = [
        b"CRX3 SignedData\0".as_slice(),
        &(signed.len() as u32).to_le_bytes(),
        signed,
        zip,
    ]
    .concat();
    for (kind, proof) in header {
        if !matches!(kind, 2 | 3) {
            continue;
        }
        let proof = fields(proof)?;
        let key = field(&proof, 1)?;
        if hash(key) != id {
            continue;
        }
        // Standard DER SubjectPublicKeyInfo prefixes for RSA-2048/3072/4096 and P-256.
        const RSA_PREFIX: &[u8] =
            b"\x30\x0d\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01\x05\x00\x03\x82";
        const EC_PREFIX: &[u8] = b"\x30\x59\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\x03\x42\x00";
        let (alg, raw): (&dyn signature::VerificationAlgorithm, &[u8]) = match kind {
            2 => {
                let body = key.get(4..)?;
                let bits = body.strip_prefix(RSA_PREFIX)?;
                if !key.starts_with(&[0x30, 0x82])
                    || usize::from(u16::from_be_bytes([key[2], key[3]])) != body.len()
                    || usize::from(u16::from_be_bytes(bits.get(..2)?.try_into().ok()?))
                        != bits.len() - 2
                    || *bits.get(2)? != 0
                {
                    return None;
                }
                (&signature::RSA_PKCS1_2048_8192_SHA256, bits.get(3..)?)
            }
            _ => (
                &signature::ECDSA_P256_SHA256_ASN1,
                key.strip_prefix(EC_PREFIX)?,
            ),
        };
        signature::UnparsedPublicKey::new(alg, raw)
            .verify(&data, field(&proof, 2)?)
            .ok()?;
        return Some((id, zip));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;
    use std::io::Write;
    #[test]
    #[ignore = "requires an online Chrome Web Store connection and CRX_ID"]
    fn store_download_and_signature() {
        let id = std::env::var("CRX_ID").unwrap();
        let data = net::download_extension(&id).unwrap();
        let (key, _) = verify_crx(&data).expect("signed package");
        let actual = key
            .iter()
            .flat_map(|b| [b >> 4, b & 15])
            .map(|n| (b'a' + n) as char)
            .collect::<String>();
        assert_eq!(actual, id);
    }
    #[test]
    #[ignore = "set CRX_FILE and CRX_ID to a downloaded store package and its expected ID"]
    fn signed_store_package() {
        let path = std::env::var_os("CRX_FILE").unwrap();
        let package = Package::open(Path::new(&path)).unwrap();
        assert!(package.signed);
        assert_eq!(package.id, std::env::var("CRX_ID").unwrap());
        assert!(package
            .text("manifest.json", &mut 1_000_000)
            .unwrap()
            .contains("manifest_version"));
        super::super::Extension::from_package(package, None, false).expect("install review");
    }

    fn archive(version: &str) -> Vec<u8> {
        let manifest = format!(
            r#"{{"name":"Archive","version":"{version}","manifest_version":3,"content_scripts":[{{"matches":["<all_urls>"],"js":["dir/a.js"]}}]}}"#
        );
        let mut files = Vec::new();
        let mut directory = Vec::new();
        for (name, source) in [
            ("manifest.json", manifest.as_bytes()),
            ("dir/a.js", b"document.title='Loaded'".as_slice()),
        ] {
            let mut compressor =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            compressor.write_all(source).unwrap();
            let data = compressor.finish().unwrap();
            let mut common = [0u8; 26];
            common[0] = 20;
            common[4] = 8;
            common[10..14].copy_from_slice(&crc32fast::hash(source).to_le_bytes());
            common[14..18].copy_from_slice(&(data.len() as u32).to_le_bytes());
            common[18..22].copy_from_slice(&(source.len() as u32).to_le_bytes());
            common[22] = name.len() as u8;
            directory.extend_from_slice(b"PK\x01\x02\x14\0");
            directory.extend(common);
            directory.extend([0; 10]);
            directory.extend((files.len() as u32).to_le_bytes());
            directory.extend(name.as_bytes());
            files.extend_from_slice(b"PK\x03\x04");
            files.extend(common);
            files.extend(name.as_bytes());
            files.extend(data);
        }
        let offset = files.len() as u32;
        files.extend_from_slice(&directory);
        files.extend_from_slice(b"PK\x05\x06\0\0\0\0\x02\0\x02\0");
        files.extend((directory.len() as u32).to_le_bytes());
        files.extend(offset.to_le_bytes());
        files.extend([0; 2]);
        files
    }

    #[test]
    fn archive_rejects_truncation_corruption_and_oversized_reads() {
        let mut bytes = archive("1");
        for end in 0..bytes.len() {
            assert!(Archive::parse(&bytes[..end]).is_none());
        }
        let zip = Archive::parse(&bytes).unwrap();
        assert!(zip.read("manifest.json", 10).is_err());
        bytes[30 + "manifest.json".len()] ^= 0xff;
        assert!(Archive::parse(&bytes)
            .unwrap()
            .read("manifest.json", 1024)
            .is_err());
    }

    #[test]
    fn loads_compressed_zip_and_verifies_crx3_before_reading_files() {
        let root = std::env::temp_dir().join(format!("browser-package-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let zip = archive("1");
        fs::write(root.join("fixture.zip"), &zip).unwrap();
        super::super::Extension::load(&root.join("fixture.zip")).unwrap();
        let random = ring::rand::SystemRandom::new();
        let alg = &signature::ECDSA_P256_SHA256_ASN1_SIGNING;
        let der = signature::EcdsaKeyPair::generate_pkcs8(alg, &random).unwrap();
        let pair = signature::EcdsaKeyPair::from_pkcs8(alg, der.as_ref(), &random).unwrap();
        let key=[b"\x30\x59\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\x03\x42\x00".as_slice(),pair.public_key().as_ref()].concat();
        let signed = [&[10u8, 16][..], &hash(&key)].concat();
        let sign = |zip: Vec<u8>| {
            let payload = [
                b"CRX3 SignedData\0".as_slice(),
                &18u32.to_le_bytes(),
                &signed,
                &zip,
            ]
            .concat();
            let sig = pair.sign(&random, &payload).unwrap();
            let proof = [
                &[10, key.len() as u8][..],
                &key,
                &[18, sig.as_ref().len() as u8],
                sig.as_ref(),
            ]
            .concat();
            let header = [
                &[26, proof.len() as u8, 1][..],
                &proof,
                &[0x82, 0xf1, 4, 18],
                &signed,
            ]
            .concat();
            [
                b"Cr24\x03\0\0\0".as_slice(),
                &(header.len() as u32).to_le_bytes(),
                &header,
                &zip,
            ]
            .concat()
        };
        let mut crx = sign(zip);
        let path = root.join("fixture.crx");
        fs::write(&path, &crx).unwrap();
        let extension = super::super::Extension::load(&path).unwrap();
        assert_eq!(extension.id().len(), 32);
        let dir = root.join("packages");
        fs::create_dir_all(&dir).unwrap();
        let review =
            |id: &str| super::super::StoreOffer::review(id, &root, &dir.join("stage"), crx.clone());
        assert!(review("wrong").is_err());
        drop(review(extension.id()).unwrap());
        assert!(!dir.join(format!("{}.crx", extension.id())).exists());
        let offer = review(extension.id()).unwrap().unwrap();
        assert!(offer.details().iter().any(|s| s.contains("<all_urls>")));
        assert_eq!(offer.approve().unwrap().unwrap().id(), extension.id());
        assert!(review(extension.id()).unwrap().is_none());
        let update = sign(archive("2"));
        let next = || {
            super::super::StoreOffer::review(
                extension.id(),
                &root,
                &dir.join("stage"),
                update.clone(),
            )
            .unwrap()
            .unwrap()
        };
        let installed = dir.join(format!("{}.crx", extension.id()));
        drop(next());
        assert_eq!(fs::read(&installed).unwrap(), crx);
        let stale = next();
        assert!(next().approve().unwrap().is_none());
        assert_eq!(fs::read(&installed).unwrap(), update);
        assert!(stale.approve().is_err());
        assert!(review(extension.id()).unwrap().is_none());
        *crx.last_mut().unwrap() ^= 1;
        fs::write(&path, &crx).unwrap();
        assert!(super::super::Extension::load(&path).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
