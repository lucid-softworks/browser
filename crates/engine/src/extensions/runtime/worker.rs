//! The broker outlives the JavaScript heap. While the heap is gone its
//! endpoint still receives ports, messages, network events and alarms.
use super::*;

impl Broker {
    pub(in crate::extensions) fn event_background(&self) -> bool {
        self.service_worker()
            || (self.manifest["manifest_version"] == 2
                && self.manifest["background"]["persistent"] == false)
    }
    pub(in crate::extensions) fn worker_context(self: &Arc<Self>) -> js::ExtensionContext {
        let broker = self.clone();
        js::ExtensionContext::EventBackground {
            worker: self.service_worker(),
            transition: Arc::new(move |phase| broker.transition(phase)),
        }
    }
    pub(super) fn poll_client(&self, s: &mut State, id: u64, queue: &Queue) {
        s.expire(id, queue);
        if let Some(c) = s.clients.get_mut(&id) {
            self.cookie_events(c, queue);
            c.external.retain(|_, port| port.connected());
            c.native.retain(|port, conn| conn.poll(*port, queue));
        }
        if !s.alarms.is_empty() && s.clients.contains_key(&id) && s.fire_alarms(now_ms()) {
            if let Err(error) = self.save_alarms(s) {
                eprintln!("Could not persist alarms — {error}")
            }
        }
    }
    fn transition(&self, phase: js::BackgroundPhase) -> bool {
        let sleeping = phase == js::BackgroundPhase::Wake;
        if sleeping
            && (self.has("idle") || self.has("system.display") || self.has("system.storage"))
        {
            self.sample_metrics();
        }
        let mut s = self.state.lock().unwrap();
        let Some((&id, client)) = s.clients.iter().find(|(_, c)| c.role == Role::Background) else {
            return false;
        };
        if phase == js::BackgroundPhase::Idle
            && client.last_active.elapsed() < Duration::from_secs(30)
        {
            return false;
        }
        let Some(queue) = client.queue.upgrade() else {
            return false;
        };
        if sleeping {
            self.poll_client(&mut s, id, &queue);
            if queue.0.lock().unwrap().is_empty() {
                return false;
            }
            let client = s.clients.get_mut(&id).unwrap();
            client.sleeping = false;
            client.context_id = next_id();
            client.last_active = Instant::now();
            client.requests.clear();
            client.idle_listener = false;
            client.display_listener = false;
            client.storage_listener = false;
            return true;
        }
        if !queue.0.lock().unwrap().is_empty()
            || !client.native.is_empty()
            || !client.external.is_empty()
            || client.debugging()
            || s.fetches > 0
            || s.pending
                .values()
                .any(|p| p.to == id || Weak::ptr_eq(&p.reply, &client.queue))
            || s.ports.values().any(|&(a, b)| a == id || b == id)
            || s.video.is_some()
            || s.chooser.is_some()
            || s.requests
                .iter()
                .any(|r| Weak::ptr_eq(&r.reply, &client.queue))
        {
            return false;
        }
        if phase == js::BackgroundPhase::Suspend {
            s.clients.get_mut(&id).unwrap().sleeping = true;
        }
        true
    }
    #[cfg(test)]
    pub(in crate::extensions) fn age_worker(&self) {
        let mut s = self.state.lock().unwrap();
        let client = s
            .clients
            .values_mut()
            .find(|c| c.role == Role::Background)
            .unwrap();
        client.last_active = Instant::now() - Duration::from_secs(31);
    }
}
