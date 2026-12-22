//! The embedding shell supplies transports. Extensions can only select a registered name.
use super::*;
use std::sync::{mpsc, OnceLock};

pub struct NativePort {
    pub input: mpsc::SyncSender<String>,
    pub output: mpsc::Receiver<String>,
    pub lifetime: Box<dyn Send>,
}
type Connector = Box<dyn Fn(&str) -> Result<NativePort, String> + Send + Sync>;
static HOSTS: OnceLock<Mutex<HashMap<String, Connector>>> = OnceLock::new();

pub fn register_native_host(name: String, connector: Connector) {
    HOSTS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(name, connector);
}
pub(super) struct Connection {
    port: NativePort,
    once: Option<(Value, Instant)>,
}
impl Connection {
    pub fn open(name: &str, id: &str, args: &Value, once: bool) -> Result<Self, String> {
        let hosts = HOSTS.get_or_init(Default::default).lock().unwrap();
        let connect = hosts.get(name).ok_or("Native host not registered")?;
        let port = connect(id)?;
        let connection = Self {
            port,
            once: once.then(|| (args["token"].clone(), Instant::now())),
        };
        if once {
            connection.send(&args["message"])?
        }
        Ok(connection)
    }
    pub fn send(&self, message: &Value) -> Result<(), String> {
        let data = message.to_string();
        if data.len() > 1024 * 1024 {
            return Err("Native message exceeds 1 MiB".into());
        }
        self.port
            .input
            .try_send(data)
            .map_err(|_| "Native host busy or disconnected".into())
    }
    pub fn poll(&mut self, id: u64, queue: &Queue) -> bool {
        let result = match self.port.output.try_recv() {
            Ok(text) => {
                serde_json::from_str::<Value>(&text).map_err(|_| "Invalid native host JSON")
            }
            Err(mpsc::TryRecvError::Empty)
                if self
                    .once
                    .as_ref()
                    .is_none_or(|(_, t)| t.elapsed() < Duration::from_secs(30)) =>
            {
                return true
            }
            Err(_) => Err("Native host disconnected or timed out"),
        };
        if let Some((token, _)) = &self.once {
            let _ = queue.push(match result {
                Ok(value) => json!({"type":"response","token":token,"value":value}),
                Err(error) => json!({"type":"response","token":token,"error":error}),
            });
            false
        } else if let Ok(message) = result {
            queue
                .push(json!({"type":"post","port":id,"message":message}))
                .is_ok()
        } else {
            let _ = queue.push(json!({"type":"disconnect","port":id}));
            false
        }
    }
}
