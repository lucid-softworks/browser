//! Opt-in Chrome native messaging. No registry search, shell expansion or page input.
use engine::NativePort;
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn read_frame(reader: &mut impl Read) -> std::io::Result<String> {
    let mut len = [0; 4];
    reader.read_exact(&mut len)?;
    let n = u32::from_ne_bytes(len) as usize;
    if n > 1024 * 1024 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut frame = vec![0; n];
    reader.read_exact(&mut frame)?;
    String::from_utf8(frame).map_err(|_| std::io::ErrorKind::InvalidData.into())
}
fn launch(path: &Path, origin: &str) -> std::io::Result<NativePort> {
    let mut child = Process(
        Command::new(path)
            .arg(origin)
            .current_dir(path.parent().unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut reader = child.0.stdout.take().unwrap();
    let mut writer = child.0.stdin.take().unwrap();
    let (input, requests) = mpsc::sync_channel::<String>(8);
    let (responses, output) = mpsc::sync_channel(8);
    std::thread::Builder::new()
        .name("native-input".into())
        .spawn(move || {
            for text in requests {
                if writer
                    .write_all(&(text.len() as u32).to_ne_bytes())
                    .and_then(|_| writer.write_all(text.as_bytes()))
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        })?;
    std::thread::Builder::new()
        .name("native-output".into())
        .spawn(move || {
            while let Ok(frame) = read_frame(&mut reader) {
                if responses.send(frame).is_err() {
                    break;
                }
            }
        })?;
    Ok(NativePort {
        input,
        output,
        lifetime: Box::new(child),
    })
}
pub fn register(file: &Path) -> Result<(), String> {
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(file).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let name = manifest["name"]
        .as_str()
        .ok_or("Missing native host name")?;
    let path = PathBuf::from(
        manifest["path"]
            .as_str()
            .ok_or("Missing native host path")?,
    );
    if manifest["type"] != "stdio"
        || !path.is_absolute()
        || !path.is_file()
        || name.split('.').any(|p| {
            p.is_empty()
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
    {
        return Err("Invalid host name, executable or transport".into());
    }
    #[cfg(windows)]
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err("Expected a native .exe host".into());
    }
    let origins = manifest["allowed_origins"]
        .as_array()
        .ok_or("Missing allowed_origins")?
        .clone();
    engine::register_native_host(
        name.to_owned(),
        Box::new(move |id| {
            let origin = format!("chrome-extension://{id}/");
            if !origins.iter().any(|o| o == &origin) {
                return Err("Native host did not allow this extension".into());
            }
            launch(&path, &origin).map_err(|e| e.to_string())
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_frames() {
        let mut data = 2u32.to_ne_bytes().to_vec();
        data.extend(b"{}");
        assert_eq!(read_frame(&mut &data[..]).unwrap(), "{}");
        assert!(read_frame(&mut &u32::MAX.to_ne_bytes()[..]).is_err());
        assert!(read_frame(&mut &data[..5]).is_err());
    }
}

#[cfg(all(test, unix))]
#[test]
fn allowed_host_exchanges_messages_and_rejects_other_ids() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let dir = std::env::temp_dir().join(format!("browser-native-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let executable = dir.join("echo.sh");
    fs::write(&executable, "#!/bin/sh\nexec cat\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("manifest.json"),r#"{"name":"Test","version":"1","manifest_version":3,"permissions":["nativeMessaging"],"action":{},"background":{"service_worker":"worker.js"}}"#).unwrap();
    fs::write(dir.join("worker.js"), "").unwrap();
    let ext = engine::Extension::load(&dir).unwrap();
    let host = dir.join("host.json");
    fs::write(&host,serde_json::json!({"type":"stdio","path":executable,"name":"test.echo","allowed_origins":[format!("chrome-extension://{}/",ext.id())]}).to_string()).unwrap();
    register(&host).unwrap();
    fs::write(dir.join("worker.js"),r#"
    (async()=>{
        const first=await chrome.runtime.sendNativeMessage("test.echo",{value:"sent"});
        const port=chrome.runtime.connectNative("test.echo");
        port.onMessage.addListener(answer=>{chrome.action.setTitle({title:answer.value});port.disconnect()});
        port.postMessage({value:first.value+" back"});
    })().catch(()=>chrome.action.setTitle({title:"rejected"}));"#).unwrap();
    let other = dir.join("other");
    fs::create_dir_all(&other).unwrap();
    for file in ["manifest.json", "worker.js"] {
        fs::copy(dir.join(file), other.join(file)).unwrap();
    }
    for (root, want) in [(&dir, "sent back"), (&other, "rejected")] {
        let extension = engine::Extension::load(root).unwrap();
        for _ in 0..150 {
            if extension.action_label().unwrap() != "Test" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(extension.action_label().unwrap(), want);
    }
    fs::remove_dir_all(dir).unwrap();
}
