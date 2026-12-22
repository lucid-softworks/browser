//! Desktop telemetry is supplied by the embedding shell. Only explicitly
//! granted capabilities can start a subscription or read a snapshot.
use super::*;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SystemMetric {
    Cpu,
    Memory,
    Storage,
    Display,
    Idle,
}
impl SystemMetric {
    fn permission(self) -> &'static str {
        match self {
            Self::Cpu => "system.cpu",
            Self::Storage => "system.storage",
            Self::Memory => "system.memory",
            Self::Display => "system.display",
            Self::Idle => "idle",
        }
    }
}
type Read = fn(SystemMetric) -> Option<Value>;
static PROVIDER: OnceLock<(&'static [SystemMetric], Read)> = OnceLock::new();

pub fn register_system_metrics(metrics: &'static [SystemMetric], read: Read) {
    let _ = PROVIDER.set((metrics, read));
}

#[derive(Default)]
pub(super) struct Watch {
    interval: Option<u64>,
    idle: Option<bool>,
    display: Option<Value>,
    disks: Option<Vec<Value>>,
    last: Option<Instant>,
}

impl Broker {
    pub(super) fn metrics(&self) -> Vec<&'static str> {
        PROVIDER
            .get()
            .map(|(metrics, _)| {
                metrics
                    .iter()
                    .map(|m| m.permission())
                    .filter(|p| self.has(p))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub(super) fn metric(&self, id: u64, args: &Value) -> Result<Value, String> {
        let (metrics, read) = PROVIDER.get().ok_or("System information unavailable")?;
        let metric = metrics
            .iter()
            .copied()
            .find(|m| args["permission"] == m.permission() && self.has(m.permission()))
            .ok_or("Missing system permission")?;
        let interval = || {
            args["interval"]
                .as_u64()
                .filter(|n| (15..=86400).contains(n))
                .ok_or("Invalid idle interval")
        };
        match args["method"].as_str() {
            Some("interval") if metric == SystemMetric::Idle => {
                self.state.lock().unwrap().watch.interval = Some(interval()?);
                Ok(Value::Null)
            }
            Some("listen")
                if matches!(
                    metric,
                    SystemMetric::Idle | SystemMetric::Display | SystemMetric::Storage
                ) =>
            {
                let mut s = self.state.lock().unwrap();
                let client = s.clients.get_mut(&id).ok_or("Context closed")?;
                if metric == SystemMetric::Idle {
                    client.idle_listener = args["listen"] == true;
                } else if metric == SystemMetric::Storage {
                    client.storage_listener = args["listen"] == true;
                } else {
                    client.display_listener = args["listen"] == true;
                }
                s.watch.last = None;
                Ok(Value::Null)
            }
            Some("capacity") if metric == SystemMetric::Storage => {
                let id = args["id"].as_str().ok_or("Invalid storage ID")?;
                let data = read(metric).ok_or("Storage unavailable")?;
                let disk = data
                    .as_array()
                    .and_then(|list| list.iter().find(|entry| entry["id"] == id))
                    .ok_or("Unknown storage ID")?;
                Ok(json!({"id":id,"availableCapacity":disk["availableCapacity"]}))
            }
            Some("get") => {
                let value = read(metric).ok_or("System information unavailable")?;
                if metric == SystemMetric::Idle {
                    Ok(json!(
                        if value.as_u64().ok_or("Missing idle time")? >= interval()? * 1000 {
                            "idle"
                        } else {
                            "active"
                        }
                    ))
                } else {
                    Ok(value)
                }
            }
            _ => Err("Invalid system request".into()),
        }
    }
    pub(super) fn sample_metrics(&self) {
        let Some((_, read)) = PROVIDER.get() else {
            return;
        };
        let (idle, display, storage, interval) = {
            let mut s = self.state.lock().unwrap();
            if s.watch
                .last
                .is_some_and(|time| time.elapsed() < Duration::from_secs(1))
            {
                return;
            }
            s.watch.last = Some(Instant::now());
            let idle = s.clients.values().any(|c| c.idle_listener);
            let display = s.clients.values().any(|c| c.display_listener);
            if !idle {
                s.watch.idle = None
            }
            if !display {
                s.watch.display = None
            }
            let storage = s.clients.values().any(|c| c.storage_listener);
            if !storage {
                s.watch.disks = None;
            }
            (idle, display, storage, s.watch.interval.unwrap_or(60))
        };
        if !idle && !display && !storage {
            return;
        }
        let state = idle
            .then(|| read(SystemMetric::Idle))
            .flatten()
            .and_then(|v| v.as_u64())
            .map(|ms| ms >= interval * 1000);
        let disks = storage.then(|| read(SystemMetric::Storage)).flatten();
        let monitors = display.then(|| read(SystemMetric::Display)).flatten();
        let mut s = self.state.lock().unwrap();
        if let Some(Value::Array(current)) = disks {
            if let Some(old) = s.watch.disks.replace(current.clone()) {
                for (list, other, attached) in [(&current, &old, true), (&old, &current, false)] {
                    for disk in list
                        .iter()
                        .filter(|d| !other.iter().any(|o| o["id"] == d["id"]))
                    {
                        for c in s.clients.values().filter(|c| c.storage_listener) {
                            if let Some(q) = c.queue.upgrade() {
                                let _ = q.push(
                                    json!({"type":"storageDevice","attached":attached,"disk":disk}),
                                );
                            }
                        }
                    }
                }
            }
        }
        if let Some(current) = state {
            if s.watch
                .idle
                .replace(current)
                .is_some_and(|old| old != current)
            {
                for c in s.clients.values().filter(|c| c.idle_listener) {
                    if let Some(q) = c.queue.upgrade() {
                        let _ =
                            q.push(json!({"type":"idle","state":if current{"idle"}else{"active"}}));
                    }
                }
            }
        }
        if let Some(current) = monitors {
            let changed = s.watch.display.as_ref().is_some_and(|old| old != &current);
            s.watch.display = Some(current);
            if changed {
                for c in s.clients.values().filter(|c| c.display_listener) {
                    if let Some(q) = c.queue.upgrade() {
                        let _ = q.push(json!({"type":"displayChanged"}));
                    }
                }
            }
        }
    }
}
