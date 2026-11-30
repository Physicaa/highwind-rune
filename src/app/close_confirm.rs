//! Local policy for explicit close actions. Only positive evidence of an idle shell
//! exempts a pane from confirmation in the conditional mode.
use super::workspace::Workspace;
use rex_rune::settings::interface::CloseConfirm;
use rexrs::api::session::Window;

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

    pub(super) fn ask_before_closing(&self, all_idle: impl FnOnce() -> bool) -> bool {
        match self.close_confirmation_mode() {
            CloseConfirm::Always => true,
            CloseConfirm::AskIfRunning => !all_idle(),
            CloseConfirm::Never => false,
        }
    }

    pub(super) fn pane_is_idle(&self, host: usize, block: &str) -> bool {
        self.hosts[host].model.pane_is_idle(block)
    }

    pub(super) fn window_blocks(window: &Window) -> impl Iterator<Item = Option<&str>> {
        window
            .layers
            .iter()
            .flat_map(|layer| layer.blocks.iter().map(|block| block.block_id.as_deref()))
    }

    pub(super) fn window_is_idle(&self, host: usize, window: &Window) -> bool {
        let mut blocks = Self::window_blocks(window).peekable();
        blocks.peek().is_some() && blocks.all(|id| id.is_some_and(|id| self.pane_is_idle(host, id)))
    }
}
