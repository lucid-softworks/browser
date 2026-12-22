//! Review a pinned store download without executing its scripts.
use super::{package::Package, runtime, Extension};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct StoreOffer {
    id: String,
    summary: Vec<String>,
    profile: PathBuf,
    bytes: Vec<u8>,
    previous: Option<String>,
}

fn version(input: &str) -> Result<[u16; 4], String> {
    let mut components = [0; 4];
    for (i, part) in input.split('.').enumerate() {
        if i >= 4
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return Err("Invalid extension version".into());
        }
        components[i] = part.parse().map_err(|_| "Invalid extension version")?;
    }
    Ok(components)
}

fn inspect(path: &Path, id: &str) -> Result<(Package, Value, String), String> {
    let package = Package::open(path)?;
    if !package.signed || package.id != id {
        return Err("Unexpected CRX signing identity".into());
    }
    let raw = package.text("manifest.json", &mut 32_000_000)?;
    let manifest: Value =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let number = manifest["version"]
        .as_str()
        .ok_or("Missing version")?
        .to_owned();
    version(&number)?;
    Ok((package, manifest, number))
}

fn summary(manifest: &Value) -> Vec<String> {
    let mut grants = std::collections::BTreeSet::new();
    for key in ["permissions", "host_permissions"] {
        for grant in manifest[key].as_array().into_iter().flatten() {
            grants.insert(format!(
                "Permission  {}",
                grant.as_str().unwrap_or("unknown")
            ));
        }
    }
    for script in manifest["content_scripts"].as_array().into_iter().flatten() {
        for site in script["matches"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            grants.insert(format!("Read and change pages  {site}"));
        }
    }
    grants.into_iter().collect()
}

impl StoreOffer {
    /// Read the saved URL only after successful removal. Never start the removed worker.
    pub fn uninstall(id: &str, profile: &Path) -> Result<Option<String>, String> {
        if id.len() != 32 || !id.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
            return Err("Invalid extension ID".into());
        }
        fs::remove_file(profile.join("packages").join(format!("{id}.crx")))
            .map_err(|e| e.to_string())?;
        let data = fs::read(profile.join(format!("{id}.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        Ok(data
            .and_then(|v| runtime::tab_url(&v["uninstallURL"]).ok())
            .filter(|url| url.len() <= 1023))
    }
    pub fn details(&self) -> &[String] {
        &self.summary
    }

    pub fn download(id: &str, profile: &Path) -> Result<Option<Self>, String> {
        let bytes = net::download_extension(id)?;
        let dir = profile.join("packages");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!(
            "{id}.{}.{}.pending",
            std::process::id(),
            runtime::next_id()
        ));
        let result = Self::review(id, profile, &path, bytes);
        let _ = fs::remove_file(path);
        result
    }

    pub(super) fn review(
        id: &str,
        profile: &Path,
        path: &Path,
        bytes: Vec<u8>,
    ) -> Result<Option<Self>, String> {
        fs::write(path, &bytes).map_err(|e| e.to_string())?;
        let (package, manifest, number) = inspect(path, id)?;
        let installed = profile.join("packages").join(format!("{id}.crx"));
        let previous = if installed.try_exists().map_err(|e| e.to_string())? {
            let (_, _, old) = inspect(&installed, id)?;
            if version(&old)? >= version(&number)? {
                return Ok(None);
            }
            Some(old)
        } else {
            None
        };
        // Validate entry points and rules without creating a JS session.
        let preview = Extension::from_package(package, None, false)?;
        let name = preview
            .action_label()
            .unwrap_or_else(|| manifest["name"].as_str().unwrap_or_default().into());
        let mut details = vec![format!("{name}  v{number}"), format!("Store ID  {id}")];
        if let Some(old) = &previous {
            details.push(format!("Replaces v{old} on restart"))
        }
        if manifest.get("background").is_some()
            || manifest.get("action").is_some()
            || manifest.get("browser_action").is_some()
        {
            details.push("Open, navigate, reload and close tabs".into());
        }
        details.extend(summary(&manifest));
        Ok(Some(Self {
            id: id.into(),
            profile: profile.into(),
            summary: details,
            bytes,
            previous,
        }))
    }

    /// A new installation can start immediately. Updates start on the next launch.
    pub fn approve(self) -> Result<Option<Extension>, String> {
        let dir = self.profile.join("packages");
        let target = dir.join(format!("{}.crx", self.id));
        let current = if target.try_exists().map_err(|e| e.to_string())? {
            Some(inspect(&target, &self.id)?.2)
        } else {
            None
        };
        if current != self.previous {
            return Err("Installed version changed during review".into());
        }
        let tmp = dir.join(format!(
            "{}.{}.{}.pending",
            self.id,
            std::process::id(),
            runtime::next_id()
        ));
        let result = (|| {
            fs::write(&tmp, self.bytes).map_err(|e| e.to_string())?;
            let extension = if current.is_none() {
                Some(Extension::load_installed(&tmp, &self.id, &self.profile)?)
            } else {
                None
            };
            fs::rename(&tmp, target).map_err(|e| e.to_string())?;
            Ok(extension)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn update_order_and_access_review() {
        assert!(version("1.10").unwrap() > version("1.9.999").unwrap());
        assert_eq!(version("2"), version("2.0.0.0"));
        for bad in ["", "1.2.3.4.5", "65536", "1.-1", "1.01"] {
            assert!(version(bad).is_err())
        }
        let details = summary(
            &serde_json::json!({"permissions":["tabs"],"host_permissions":["https://a/*"],"content_scripts":[{"matches":["<all_urls>"]}]}),
        );
        assert_eq!(
            details,
            [
                "Permission  https://a/*",
                "Permission  tabs",
                "Read and change pages  <all_urls>"
            ]
        );
    }
}
