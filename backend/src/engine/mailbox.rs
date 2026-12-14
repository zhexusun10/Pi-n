//! A reservation pins a specific RPC instance while the Run commits a receipt.
//! Dropping an unsent reservation never writes to Pi or leaves a handoff lease.
use super::*;
use crate::api_contract::StreamingBehavior;

pub(crate) const ACK_WINDOW: Duration = Duration::from_secs(10);

pub(crate) struct Reservation {
    rpc: NodeRpc,
    id: String,
    command: String,
    sent: bool,
}

impl Reservation {
    pub(crate) fn node(
        execution: &str,
        instruction: &str,
        images: Option<&[crate::model::ImageAttachment]>,
        id: &str,
        behavior: StreamingBehavior,
    ) -> Result<Self, String> {
        let text = format!("{instruction}\n\n<pi-n-node-steer-id>{id}</pi-n-node-steer-id>");
        Self::reserve(execution, &text, images, id, behavior, None)
    }

    pub(crate) fn planner(
        run: &str,
        instruction: &str,
        images: Option<&[crate::model::ImageAttachment]>,
        id: &str,
        behavior: StreamingBehavior,
    ) -> Result<Option<Self>, String> {
        planner_registration(run)?
            .map(|planner| Self::reserve(&planner.id, instruction, images, id, behavior, None))
            .transpose()
    }

    pub(super) fn reserve(
        execution: &str,
        instruction: &str,
        images: Option<&[crate::model::ImageAttachment]>,
        id: &str,
        behavior: StreamingBehavior,
        reply: Option<mpsc::Sender<Result<Value, String>>>,
    ) -> Result<Self, String> {
        let mut command = serde_json::json!({"id":id,"type":"prompt","message":instruction,"streamingBehavior":behavior});
        if let Some(images) = images.filter(|items| !items.is_empty()) {
            command["images"] = crate::model::ImageAttachment::rpc_payload(images);
        }
        let command = command.to_string();
        let registry = NODE_RPC
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| e.to_string())?;
        let rpc = registry
            .get(execution)
            .cloned()
            .ok_or("Node execution is no longer accepting messages")?;
        let mut pending = rpc.pending.lock().map_err(|e| e.to_string())?;
        if pending.contains_key(id) {
            return Err("Duplicate pending Pi command".into());
        }
        pending.insert(
            id.into(),
            PendingRpcReply {
                tx: reply,
                expires_at: None,
            },
        );
        drop(pending);
        Ok(Self {
            rpc,
            id: id.into(),
            command,
            sent: false,
        })
    }

    pub(crate) fn send(mut self) -> Result<(), String> {
        self.enqueue()
    }

    pub(super) fn wait(mut self, rx: mpsc::Receiver<Result<Value, String>>) -> Result<(), String> {
        self.enqueue()?;
        rx.recv_timeout(ACK_WINDOW)
            .map_err(|_| "Node did not acknowledge the steer request")??;
        Ok(())
    }

    fn enqueue(&mut self) -> Result<(), String> {
        let mut pending = self.rpc.pending.lock().map_err(|e| e.to_string())?;
        let reply = pending
            .get_mut(&self.id)
            .ok_or("Pi process ended before delivery")?;
        self.rpc
            .sender
            .send(std::mem::take(&mut self.command))
            .map_err(|_| "Node RPC input closed")?;
        if reply.tx.is_none() {
            // Start the timeout only after the durable commit and actual enqueue.
            reply.expires_at = Some(Instant::now() + ACK_WINDOW);
            self.sent = true;
        }
        Ok(())
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.sent {
            if let Ok(mut pending) = self.rpc.pending.lock() {
                pending.remove(&self.id);
            }
        }
    }
}
