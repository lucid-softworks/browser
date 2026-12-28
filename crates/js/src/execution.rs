//! Bounded host operations. The engine's cancellation flag is sticky; a stopped session is
//! discarded rather than resuming partially executed author code.
pub(crate) use lumen::execution::ExecutionControl;
pub(crate) const EXECUTION_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);
/// Manual profiling can opt into longer tasks without changing normal browsing limits.
pub(crate) fn execution_budget() -> std::time::Duration {
    std::env::var("BROWSER_SCRIPT_BUDGET_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (1..=600_000).contains(value))
        .map(std::time::Duration::from_millis)
        .unwrap_or(EXECUTION_BUDGET)
}
pub(crate) const EXECUTION_STOPPED: &str =
    "JavaScript execution stopped (deadline or cancellation); reload the page to resume";

pub(crate) fn controlled_engine(control: &ExecutionControl) -> lumen::Engine {
    let mut engine = lumen::Engine::new();
    // Only install the standalone store. Browser owns fetch, Response and the DOM.
    lumen_host::install(&mut engine, &[lumen_web::wasm_extension()]);
    engine.ctx().set_execution_control(control.clone());
    engine
}

use std::sync::{mpsc, Arc};
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum ScriptDecision {
    Wait,
    Stop,
}

/// Each prompt gets a fresh reply channel. None dismisses the outstanding prompt,
/// including when the page recovers before the user responds.
pub type ScriptPrompt = Arc<dyn Fn(Option<mpsc::Sender<ScriptDecision>>) + Send + Sync>;

pub(crate) fn receive<T>(
    rx: &mpsc::Receiver<T>,
    execution: &ExecutionControl,
    prompt: Option<&ScriptPrompt>,
    budget: Duration,
    grace: Duration,
) -> Result<T, mpsc::RecvTimeoutError> {
    use mpsc::RecvTimeoutError::Timeout;
    let Some(prompt) = prompt else {
        return rx.recv_timeout(budget + grace);
    };
    // Keep the VM running while the tab worker waits. The window can reply
    // directly, even when the ordinary tab command queue is full.
    loop {
        match rx.recv_timeout(budget) {
            Err(Timeout) if !execution.is_cancelled() => {}
            result => return result,
        }
        let (reply, decision) = mpsc::channel();
        prompt(Some(reply));
        let result = loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Err(Timeout) if !execution.is_cancelled() => {}
                result => break Some(result),
            }
            match decision.try_recv() {
                Ok(ScriptDecision::Wait) => break None,
                Err(mpsc::TryRecvError::Empty) => continue,
                Ok(ScriptDecision::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    execution.cancel();
                    break Some(Err(Timeout));
                }
            }
        };
        prompt(None);
        if let Some(result) = result {
            return result;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_rearms_then_stop_cancels_only_this_execution() {
        let control = ExecutionControl::default();
        let (_tx, rx) = mpsc::channel::<()>();
        let (events, prompts) = mpsc::channel();
        let notify: ScriptPrompt = Arc::new(move |reply| events.send(reply).unwrap());
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                receive(
                    &rx,
                    &control,
                    Some(&notify),
                    Duration::from_millis(1),
                    Duration::ZERO,
                )
                .map_err(|_| control.is_cancelled())
            });
            let next = || prompts.recv_timeout(Duration::from_secs(5)).unwrap();
            let first = next().unwrap();
            first.send(ScriptDecision::Wait).unwrap();
            assert!(next().is_none());
            let second = next().unwrap();
            assert!(first.send(ScriptDecision::Stop).is_err());
            second.send(ScriptDecision::Stop).unwrap();
            assert!(next().is_none());
            assert_eq!(worker.join().unwrap(), Err(true));
        });
    }

    #[test]
    fn recovery_dismisses_prompt_without_cancelling() {
        let control = ExecutionControl::default();
        let (tx, rx) = mpsc::channel();
        let (events, prompts) = mpsc::channel();
        let notify: ScriptPrompt = Arc::new(move |reply| {
            if reply.is_some() {
                tx.send(42).unwrap();
            }
            events.send(reply).unwrap();
        });
        assert_eq!(
            receive(
                &rx,
                &control,
                Some(&notify),
                Duration::from_millis(1),
                Duration::ZERO
            ),
            Ok(42)
        );
        let stale = prompts.try_recv().unwrap().unwrap();
        assert!(prompts.try_recv().unwrap().is_none());
        assert!(stale.send(ScriptDecision::Stop).is_err());
        assert!(!control.is_cancelled());
    }
}
