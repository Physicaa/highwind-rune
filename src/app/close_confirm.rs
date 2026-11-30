//! Local policy for explicit close actions. Only positive evidence of an idle shell
//! exempts a pane from confirmation in the conditional mode.
use super::{
    panel::Panel,
    workspace::{HostId, Workspace},
};
use rex_rune::{
    connection::{
        HostCommand,
        close_evidence::{Attempt, CloseKey, CloseResult, Target},
    },
    settings::interface::CloseConfirm,
};
use rexrs::api::session::Window;

pub(super) struct PendingClose {
    receipt: CloseReceipt,
    confirmation: Confirmation,
}

struct CloseReceipt {
    host: HostId,
    epoch: u64,
    key: CloseKey,
}

enum Confirmation {
    Dialog(Box<Panel>),
    Session(
        super::panel::SessionTarget,
        rex_rune::connection::session_close::Blocks,
    ),
}

impl Workspace {
    /// Returned actions and ambiguous keyboard targets always use the existing prompt.
    pub(super) fn with_close_confirmation(&mut self, run: impl FnOnce(&mut Self)) {
        let previous = std::mem::replace(&mut self.force_close_confirmation, true);
        run(self);
        self.force_close_confirmation = previous;
    }

    pub(super) fn close_confirmation_mode(&self) -> CloseConfirm {
        if self.force_close_confirmation {
            CloseConfirm::Always
        } else {
            self.settings.interface.close_confirm
        }
    }

    /// Keep the exact confirmation the caller built, in case the worker rejects its evidence.
    pub(super) fn try_conditional_close(
        &mut self,
        index: usize,
        session: &str,
        target: Target,
        inventory: Option<(&[String], u64)>,
    ) {
        if self.close_confirmation_mode() != CloseConfirm::AskIfRunning {
            return;
        }
        if let Some(pending) = self.queue_conditional_close(index, session, target, inventory) {
            self.pending_close = Some(PendingClose {
                receipt: pending,
                confirmation: Confirmation::Dialog(Box::new(
                    self.take_panel().expect("close dialog"),
                )),
            });
        }
    }

    fn queue_conditional_close(
        &mut self,
        index: usize,
        session: &str,
        target: Target,
        inventory: Option<(&[String], u64)>,
    ) -> Option<CloseReceipt> {
        if self.pending_close.is_some() {
            return None;
        }
        let host = &self.hosts[index];
        let id = self.next_close;
        let attempt = Attempt::capture(&host.model, id, session, target, inventory)?;
        host.connection
            .commands
            .send(HostCommand::ConditionalClose(Box::new(attempt)))
            .ok()?;
        self.next_close += 1;
        Some(CloseReceipt {
            host: host.id,
            epoch: host.model.connection_epoch,
            key: CloseKey::Tracked(id),
        })
    }

    pub(super) fn queue_session_close(
        &mut self,
        target: &super::panel::SessionTarget,
        reply: &rex_rune::connection::session_close::Reply,
        mode: CloseConfirm,
    ) -> bool {
        use rex_rune::connection::{HumanClose, session_close::Blocks};
        if self.pending_close.is_some() {
            return false;
        }
        let host = &self.hosts[target.host];
        let receipt = match &reply.blocks {
            Blocks::Empty
                if host
                    .model
                    .views
                    .get(&target.session)
                    .is_some_and(|view| view.windows.is_empty()) =>
            {
                if host
                    .connection
                    .commands
                    .send(HostCommand::Close {
                        kind: HumanClose::Session,
                        payload: serde_json::json!({"session_id": target.session}),
                        epoch: Some(reply.epoch),
                    })
                    .is_err()
                {
                    return false;
                }
                Some(CloseReceipt {
                    host: host.id,
                    epoch: reply.epoch,
                    key: CloseKey::Empty(target.session.clone()),
                })
            }
            Blocks::Placed(ids) if mode == CloseConfirm::AskIfRunning => self
                .queue_conditional_close(
                    target.host,
                    &target.session,
                    Target::Session,
                    Some((ids, reply.seq)),
                ),
            _ => None,
        };
        if let Some(receipt) = receipt {
            self.pending_close = Some(PendingClose {
                receipt,
                confirmation: Confirmation::Session(target.clone(), reply.blocks.clone()),
            });
            true
        } else {
            false
        }
    }

    pub(super) fn finish_conditional_close(&mut self, index: usize, result: Option<CloseResult>) {
        let (Some(pending), Some(result)) = (&self.pending_close, result) else {
            return;
        };
        if self.hosts[index].id != pending.receipt.host || result.key != pending.receipt.key {
            return;
        }
        let pending = self.pending_close.take().expect("matched close");
        let Some(sent) = result.review_after else {
            return;
        };
        if self.panel.is_some() {
            self.inform("Close stopped. Choose what to close again when you finish here.");
            return;
        }
        match pending.confirmation {
            Confirmation::Session(target, blocks) => self.confirm_session_close(target, blocks),
            Confirmation::Dialog(mut panel) => {
                if sent != 0
                    && let super::panel::PanelKind::Confirm {
                        payload,
                        description,
                        ..
                    } = &mut panel.kind
                {
                    let (field, singular, plural) = if panel.tab.is_some() {
                        ("window_ids", "tab", "tabs")
                    } else {
                        ("block_ids", "pane", "panes")
                    };
                    let ids = payload[field].as_array_mut().expect("captured close list");
                    ids.drain(..sent);
                    let count = ids.len();
                    let noun = if count == 1 { singular } else { plural };
                    let host = &self.settings.hosts[index].label;
                    panel.title = format!("Close the {count} remaining {noun}?");
                    *description = format!(
                        "Ends every program in the remaining {noun} on {host}. Closing the app itself leaves programs running."
                    );
                }
                self.panel = Some(*panel);
            }
        }
        self.panel
            .as_mut()
            .expect("restored close dialog")
            .close_epoch = Some((pending.receipt.host, pending.receipt.epoch));
    }

    pub(super) fn forget_pending_close(&mut self, host: HostId) {
        if self
            .pending_close
            .as_ref()
            .is_some_and(|p| p.receipt.host == host)
        {
            self.pending_close = None;
        }
    }

    pub(super) fn window_blocks(window: &Window) -> impl Iterator<Item = Option<&str>> {
        window
            .layers
            .iter()
            .flat_map(|layer| layer.blocks.iter().map(|block| block.block_id.as_deref()))
    }

    pub(super) fn window_is_idle(&self, host: usize, session: &str, window: &Window) -> bool {
        let mut blocks = Self::window_blocks(window).peekable();
        blocks.peek().is_some()
            && blocks.all(|id| {
                id.is_some_and(|id| self.hosts[host].model.idle_proof(session, id).is_some())
            })
    }
}
