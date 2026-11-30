//! Local policy for explicit close actions. Only positive evidence of an idle shell
//! exempts a pane from confirmation in the conditional mode.
use super::{
    panel::Panel,
    workspace::{HostId, Workspace},
};
use rex_rune::{
    connection::{
        HostCommand,
        close_evidence::{Attempt, Target},
    },
    settings::interface::CloseConfirm,
};
use rexrs::api::session::Window;

pub(super) struct PendingClose {
    host: HostId,
    epoch: u64,
    id: u64,
    dialog: Panel,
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
        inventory: Option<&[String]>,
    ) {
        let verified_empty = target == Target::Session && inventory == Some(&[]);
        if (!verified_empty && self.close_confirmation_mode() != CloseConfirm::AskIfRunning)
            || self.pending_close.is_some()
        {
            return;
        }
        let host = &self.hosts[index];
        let id = self.next_close;
        if let Some(attempt) = Attempt::capture(&host.model, id, session, target, inventory)
            && host
                .connection
                .commands
                .send(HostCommand::ConditionalClose(Box::new(attempt)))
                .is_ok()
        {
            let (host, epoch) = (host.id, host.model.connection_epoch);
            self.next_close += 1;
            let dialog = self.take_panel().expect("captured close dialog");
            self.pending_close = Some(PendingClose {
                host,
                epoch,
                id,
                dialog,
            });
        }
    }

    pub(super) fn finish_conditional_close(&mut self, index: usize, result: Option<(u64, bool)>) {
        let host = &self.hosts[index];
        let Some(pending) = &self.pending_close else {
            return;
        };
        if host.id != pending.host {
            return;
        }
        let sent = match result {
            Some((id, sent)) if id == pending.id => sent,
            _ if !host.model.connected || host.model.connection_epoch != pending.epoch => false,
            _ => return,
        };
        let mut pending = self.pending_close.take().expect("matched close");
        if !sent {
            pending.dialog.close_epoch = Some((pending.host, pending.epoch));
            self.panel = Some(pending.dialog);
        }
    }

    pub(super) fn forget_pending_close(&mut self, host: HostId) {
        if self.pending_close.as_ref().is_some_and(|p| p.host == host) {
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
