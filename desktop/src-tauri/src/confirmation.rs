use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalPrompt {
    pub id: String,
    pub summary: String,
}

struct PendingApproval {
    prompt: ApprovalPrompt,
    response: mpsc::Sender<bool>,
}

#[derive(Clone, Default)]
pub struct ApprovalBroker {
    next_id: Arc<AtomicU64>,
    pending: Arc<Mutex<Option<PendingApproval>>>,
}

impl ApprovalBroker {
    pub fn request(
        &self,
        summary: String,
        notify: impl Fn(Option<ApprovalPrompt>),
    ) -> Result<bool, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let prompt = ApprovalPrompt { id: id.to_string(), summary };
        let (response, receiver) = mpsc::channel();
        {
            let mut pending = self.pending.lock().map_err(|_| "approval state unavailable")?;
            if pending.is_some() {
                return Err("Another approval is already waiting".into());
            }
            *pending = Some(PendingApproval { prompt: prompt.clone(), response });
        }

        notify(Some(prompt.clone()));
        let result = receiver.recv_timeout(Duration::from_secs(60));
        if let Ok(mut pending) = self.pending.lock() {
            if pending.as_ref().map(|pending| pending.prompt.id.as_str()) == Some(prompt.id.as_str()) {
                pending.take();
            }
        }
        notify(None);

        match result {
            Ok(approved) => Ok(approved),
            Err(mpsc::RecvTimeoutError::Timeout) => Err("Approval timed out; the action did not run".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("Approval could not be completed; the action did not run".into()),
        }
    }

    pub fn resolve(&self, id: &str, approved: bool) -> Result<(), String> {
        let pending = {
            let mut pending = self.pending.lock().map_err(|_| "approval state unavailable")?;
            if pending.as_ref().map(|pending| pending.prompt.id.as_str()) == Some(id) {
                pending.take()
            } else {
                None
            }
        };
        let pending = pending.ok_or_else(|| "This approval is no longer waiting".to_string())?;
        pending.response.send(approved).map_err(|_| "Approval request is no longer active".to_string())
    }

    pub fn resolve_current(&self, approved: bool) -> Result<(), String> {
        let id = self.pending.lock()
            .map_err(|_| "approval state unavailable")?
            .as_ref()
            .map(|pending| pending.prompt.id.clone())
            .ok_or_else(|| "No approval is waiting".to_string())?;
        self.resolve(&id, approved)
    }
}

#[cfg(test)]
mod tests {
    use super::ApprovalBroker;
    use std::sync::mpsc;

    #[test]
    fn approval_waits_for_the_matching_decision() {
        let broker = ApprovalBroker::default();
        let (prompt_tx, prompt_rx) = mpsc::channel();
        let worker_broker = broker.clone();
        let worker = std::thread::spawn(move || {
            worker_broker.request("Add the meeting?".into(), |prompt| {
                if let Some(prompt) = prompt {
                    prompt_tx.send(prompt).unwrap();
                }
            })
        });

        let prompt = prompt_rx.recv().unwrap();
        broker.resolve(&prompt.id, true).unwrap();
        assert!(worker.join().unwrap().unwrap());
    }

    #[test]
    fn stale_approval_ids_cannot_resolve_a_request() {
        let broker = ApprovalBroker::default();
        let (prompt_tx, prompt_rx) = mpsc::channel();
        let worker_broker = broker.clone();
        let worker = std::thread::spawn(move || {
            worker_broker.request("Delete the event?".into(), |prompt| {
                if let Some(prompt) = prompt {
                    prompt_tx.send(prompt).unwrap();
                }
            })
        });

        let prompt = prompt_rx.recv().unwrap();
        assert!(broker.resolve("old-request", true).is_err());
        broker.resolve(&prompt.id, false).unwrap();
        assert!(!worker.join().unwrap().unwrap());
    }
}
