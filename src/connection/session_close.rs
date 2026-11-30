//! One-shot block inventories for a person's request to close a session without asking.
use super::{Client, Shared};
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use rexrs::api::{Method, session};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

pub const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocks {
    Empty,
    /// A complete inventory of IDs, all placed in windows.
    Placed(Vec<String>),
    Present,
    Unknown,
    SessionGone,
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub epoch: u64,
    pub seq: u64,
    pub session: String,
    pub blocks: Blocks,
}

// Unlike the generated response type, this requires an explicit, non-null array.
// An absent inventory can never authorize a session close.
#[derive(serde::Deserialize)]
struct Inventory {
    blocks: Vec<session::Block>,
}

impl Inventory {
    fn classify(self) -> Blocks {
        if self.blocks.is_empty() {
            return Blocks::Empty;
        }
        let ids = self
            .blocks
            .into_iter()
            .map(|block| {
                block
                    .block_id
                    .filter(|id| !id.is_empty() && block.placement == "placed")
            })
            .collect::<Option<Vec<_>>>();
        ids.map_or(Blocks::Present, Blocks::Placed)
    }
}

#[derive(Default)]
pub(super) struct Reader {
    sessions: HashSet<String>,
    reads: FuturesUnordered<BoxFuture<'static, (Reply, Instant)>>,
    verified_empty: HashMap<String, (u64, Instant)>,
}

impl Reader {
    pub async fn start(
        &mut self,
        control: &mut Client,
        shared: &Shared,
        epoch: u64,
        session: String,
        deadline: Instant,
    ) -> rexrs::Result<()> {
        if shared.model.lock().expect("host model").connection_epoch != epoch
            || self.sessions.contains(&session)
        {
            return Ok(());
        }
        self.verified_empty.remove(&session);
        let deadline = deadline.min(Instant::now() + TIMEOUT);
        let mut result = Reply {
            epoch,
            seq: 0,
            session,
            blocks: Blocks::Unknown,
        };
        if deadline <= Instant::now() {
            record(shared, result);
            return Ok(());
        }
        let deadline = tokio::time::Instant::from_std(deadline);
        // The method is available at API 0. Treat a refusal on any server as unknown.
        let request = control.transport().detach(
            session::ListBlocks::NAME,
            session::ListBlocks::new(&result.session),
        );
        let reply = match tokio::time::timeout_at(deadline, request).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(error @ (rexrs::Error::Transport(_) | rexrs::Error::Closed { .. }))) => {
                return Err(error);
            }
            _ => {
                record(shared, result);
                return Ok(());
            }
        };
        self.sessions.insert(result.session.clone());
        self.reads.push(Box::pin(async move {
            if let Ok(Ok(text)) = tokio::time::timeout_at(deadline, reply).await {
                result.blocks = match crate::transport::detached_result_with_seq::<Inventory>(&text)
                {
                    Ok(reply) if reply.seq != 0 => {
                        result.seq = reply.seq;
                        reply.value.classify()
                    }
                    Err(rexrs::Error::Api(rexrs::ApiError::SessionNotFound { .. })) => {
                        Blocks::SessionGone
                    }
                    _ => Blocks::Unknown,
                };
            }
            (result, deadline.into_std())
        }));
        Ok(())
    }

    pub fn in_flight(&self) -> bool {
        !self.reads.is_empty()
    }

    pub async fn finished(&mut self, shared: &Shared) {
        let (reply, deadline) = self.reads.next().await.expect("in-flight session check");
        self.sessions.remove(&reply.session);
        self.verified_empty
            .retain(|_, (_, deadline)| *deadline > Instant::now());
        if reply.blocks == Blocks::Empty {
            self.verified_empty
                .insert(reply.session.clone(), (reply.seq, deadline));
        }
        record(shared, reply);
    }

    pub fn take_empty(&mut self, session: &str) -> Option<(u64, Instant)> {
        self.verified_empty.remove(session)
    }
}

fn record(shared: &Shared, reply: Reply) {
    shared.update(|m| {
        if m.connected && m.connection_epoch == reply.epoch {
            m.session_close_checks.push(reply);
        }
    });
}
