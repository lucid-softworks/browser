//! Linux host metrics for explicitly permitted extension contexts. All file
//! names, X11 requests and response fields are selected by the shell.
use engine::SystemMetric::{self, *};
use serde_json::{json, Value};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::ConnectionExt as _, screensaver::ConnectionExt as _, xproto::ConnectionExt as _,
    },
};

pub fn register() {
    let metrics: &'static [_] =
        if std::env::var_os("DISPLAY").is_some() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            &[Cpu, Memory, Storage, Idle, Display]
        } else {
            &[Cpu, Memory, Storage]
        };
    engine::register_system_metrics(metrics, read);
}
fn read(metric: SystemMetric) -> Option<Value> {
    match metric {
        Cpu => cpu(
            &std::fs::read_to_string("/proc/cpuinfo").ok()?,
            &std::fs::read_to_string("/proc/stat").ok()?,
        ),
        Storage => storage(&std::fs::read_to_string("/proc/self/mountinfo").ok()?),
        Memory => memory(&std::fs::read_to_string("/proc/meminfo").ok()?),
        Idle | Display => {
            let (conn, index) = x11rb::connect(None).ok()?;
            let root = conn.setup().roots[index].root;
            if metric == Idle {
                return Some(json!(
                    conn.screensaver_query_info(root)
                        .ok()?
                        .reply()
                        .ok()?
                        .ms_since_user_input
                ));
            }
            let list = conn
                .randr_get_monitors(root, true)
                .ok()?
                .reply()
                .ok()?
                .monitors;
            let has_primary = list.iter().any(|m| m.primary);
            let mut monitors = vec![];
            for (i, m) in list.into_iter().enumerate() {
                let name =
                    String::from_utf8_lossy(&conn.get_atom_name(m.name).ok()?.reply().ok()?.name)
                        .into_owned();
                let bounds = json!({"left":m.x,"top":m.y,"width":m.width,"height":m.height});
                let dpi = |px: u16, mm: u32| {
                    if mm == 0 {
                        96.
                    } else {
                        f64::from(px) * 25.4 / f64::from(mm)
                    }
                };
                let internal = name.starts_with("eDP") || name.starts_with("LVDS");
                monitors.push(json!({"id":m.name.to_string(),"name":name,"isPrimary":m.primary||(!has_primary&&i==0),
                    "isInternal":internal,"isEnabled":true,"bounds":bounds,"workArea":bounds,
                    "dpiX":dpi(m.width,m.width_in_millimeters),"dpiY":dpi(m.height,m.height_in_millimeters)}));
            }
            Some(Value::Array(monitors))
        }
    }
}
// Only enumerate local mounted block devices. Never accept a path from JS
// or reveal a mount point, disk serial number or filesystem UUID.
fn storage(mounts: &str) -> Option<Value> {
    use std::collections::BTreeMap;
    let mut disks = BTreeMap::new();
    for line in mounts.lines() {
        let Some((info, source)) = line.split_once(" - ") else {
            continue;
        };
        let mut fields = info.split_whitespace();
        let Some(id) = fields.nth(2) else { continue };
        let Some(mount) = fields.nth(1) else { continue };
        let Some(device) = source
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.strip_prefix("/dev/"))
        else {
            continue;
        };
        if disks.contains_key(id) || !id.bytes().all(|b| b.is_ascii_digit() || b == b':') {
            continue;
        }
        let Ok(block) = std::fs::canonicalize(format!("/sys/dev/block/{id}")) else {
            continue;
        };
        let mount = mount
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\");
        let Ok(stat) = rustix::fs::statvfs(mount.as_str()) else {
            continue;
        };
        let removable = block
            .ancestors()
            .find_map(|path| std::fs::read_to_string(path.join("removable")).ok())
            .is_some_and(|v| v.trim() == "1");
        disks.insert(
            id,
            json!({"id":id,"name":device.rsplit('/').next().unwrap_or_default(),
            "type":if removable{"removable"}else{"fixed"},
            "capacity":stat.f_blocks.saturating_mul(stat.f_frsize),
            "availableCapacity":stat.f_bavail.saturating_mul(stat.f_frsize)}),
        );
    }
    Some(Value::Array(disks.into_values().collect()))
}

fn temperatures() -> Vec<f64> {
    let mut values = Vec::new();
    let Ok(chips) = std::fs::read_dir("/sys/class/hwmon") else {
        return values;
    };
    for chip in chips.flatten() {
        let dir = chip.path();
        let Ok(name) = std::fs::read_to_string(dir.join("name")) else {
            continue;
        };
        if !matches!(
            name.trim(),
            "coretemp" | "k10temp" | "zenpower" | "cpu_thermal"
        ) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(dir) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("temp") || !name.ends_with("_input") {
                continue;
            }
            if let Some(temp) = std::fs::read_to_string(file.path())
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                values.push(temp as f64 / 1000.);
            }
        }
    }
    values
}
fn field<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    source
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim() == name)
        .map(|(_, v)| v.trim())
}
fn memory(source: &str) -> Option<Value> {
    let bytes = |key: &str| {
        field(source, key)?
            .strip_suffix(" kB")?
            .trim()
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    Some(json!({"capacity":bytes("MemTotal")?,"availableCapacity":bytes("MemAvailable")?}))
}
fn cpu(info: &str, stat: &str) -> Option<Value> {
    let hz = rustix::param::clock_ticks_per_second();
    let mut processors = vec![];
    for line in stat.lines() {
        let mut fields = line.split_whitespace();
        if !fields
            .next()
            .and_then(|s| s.strip_prefix("cpu"))
            .is_some_and(|s| s.parse::<u32>().is_ok())
        {
            continue;
        }
        let mut ticks = fields
            .take(8)
            .map(|v| v.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()?;
        ticks.resize(8, 0);
        let ms = |t: u64| t.saturating_mul(1000) / hz;
        let user = ms(ticks[0] + ticks[1]);
        let kernel = ms(ticks[2] + ticks[5] + ticks[6] + ticks[7]);
        let idle = ms(ticks[3] + ticks[4]);
        processors.push(
            json!({"usage":{"user":user,"kernel":kernel,"idle":idle,"total":user+kernel+idle}}),
        );
    }
    if processors.is_empty() {
        return None;
    }
    let flags = field(info, "flags").unwrap_or_default();
    let features = [
        "mmx", "sse", "sse2", "sse3", "ssse3", "sse4_1", "sse4_2", "avx",
    ]
    .into_iter()
    .filter(|&feature| {
        flags
            .split_whitespace()
            .any(|v| v == feature || v == "pni" && feature == "sse3")
    })
    .collect::<Vec<_>>();
    let name = field(info, "model name")
        .or_else(|| field(info, "Hardware"))
        .unwrap_or(std::env::consts::ARCH);
    Some(
        json!({"numOfProcessors":processors.len(),"archName":std::env::consts::ARCH,"modelName":name,"features":features,"processors":processors,"temperatures":temperatures()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mounted_storage_exposes_capacity_without_mount_paths() {
        let devices = read(Storage).unwrap();
        for device in devices.as_array().unwrap() {
            assert!(!device["name"].as_str().unwrap().contains('/'));
            assert!(
                device["capacity"].as_u64().unwrap()
                    >= device["availableCapacity"].as_u64().unwrap()
            );
        }
        assert_eq!(
            storage("1 2 0:10 / /private rw - tmpfs tmpfs rw"),
            Some(json!([]))
        );
    }

    #[test]
    fn system_cpu_and_memory_have_consistent_units() {
        let memory = memory("MemTotal: 800 kB\nMemFree: 43 kB\nMemAvailable: 200 kB").unwrap();
        assert_eq!(memory["availableCapacity"], 204800);
        let data = cpu(
            "model name : Test\nflags : mmx pni hidden",
            "cpu 1 2 3 4\ncpu0 1 2 3 4 5 6 7 8\ncpu1 1 2 3 4\nintr 1",
        )
        .unwrap();
        assert_eq!(data["numOfProcessors"], 2);
        assert_eq!(data["features"], json!(["mmx", "sse3"]));
        let usage = &data["processors"][0]["usage"];
        assert_eq!(
            usage["total"],
            ["user", "idle", "kernel"]
                .iter()
                .map(|&k| usage[k].as_u64().unwrap())
                .sum::<u64>()
        );
    }
    #[test]
    #[ignore = "requires X11 with RandR and ScreenSaver"]
    fn read_x11_metrics() {
        assert!(read(Idle).unwrap().is_u64());
        assert!(read(Display)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["isPrimary"] == true));
    }
}
