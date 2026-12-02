//! Which of the window's own buttons the desktop asks for, and on which side.
//!
//! Where Rex draws the window's frame ([`OWN_FRAME`](super::OWN_FRAME)) it draws the buttons
//! too, so it follows the desktop's button layout as the desktop's own apps do: GNOME's
//! `org.gnome.desktop.wm.preferences` `button-layout`, read through the desktop's Settings
//! portal on X11 and Wayland alike and kept current. A desktop that names no layout (no
//! portal, or one without GNOME's key, as on KDE Plasma) keeps Close alone at the right.

/// One of the window's own buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Minimize,
    Maximize,
    Close,
}

/// The buttons at one end of the toolbar, left to right, at most one of each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Side([Option<Button>; 3]);

impl Side {
    const NONE: Self = Self([None; 3]);

    pub fn iter(&self) -> impl Iterator<Item = Button> + '_ {
        self.0.iter().flatten().copied()
    }
}

/// The window's buttons as the desktop lays them out: the ones at the window's left end and
/// the ones at its right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonLayout {
    pub left: Side,
    pub right: Side,
}

impl Default for ButtonLayout {
    fn default() -> Self {
        Self::CLOSE
    }
}

impl ButtonLayout {
    /// Close alone at the right: GNOME's own default (`appmenu:close`), and what Rex draws
    /// where no desktop names a layout.
    pub const CLOSE: Self = Self {
        left: Side::NONE,
        right: Side([Some(Button::Close), None, None]),
    };

    /// GNOME's `button-layout`: the left end's buttons, a colon, the right end's, each a
    /// comma-separated list read left to right (`appmenu:minimize,maximize,close`,
    /// `close,minimize,maximize:`). A layout with no colon names the left end only, as GTK
    /// reads it. Names that are not window buttons (`appmenu`, `icon`, `menu`, `spacer`) are
    /// skipped, and so is a button's second mention. A layout that names none draws none.
    pub fn parse(layout: &str) -> Self {
        let (left, right) = layout.split_once(':').unwrap_or((layout, ""));
        let mut seen = Vec::with_capacity(3);
        let mut side = |names: &str| {
            let mut out = [None; 3];
            let mut n = 0;
            for name in names.split(',') {
                let button = match name.trim() {
                    "minimize" => Button::Minimize,
                    "maximize" => Button::Maximize,
                    "close" => Button::Close,
                    _ => continue,
                };
                if !seen.contains(&button) {
                    seen.push(button);
                    out[n] = Some(button);
                    n += 1;
                }
            }
            Side(out)
        };
        let left = side(left);
        let right = side(right);
        Self { left, right }
    }
}

const NAMESPACE: &str = "org.gnome.desktop.wm.preferences";
const KEY: &str = "button-layout";

/// Follows the desktop's button layout while the returned watch lives: `on_change` gets the
/// layout once the desktop answers, then each new one. It runs on a thread of Rune's, so it
/// hands the layout to the UI itself. Never called where no desktop names a layout; `None`
/// where the system frames the window and draws the buttons itself.
pub fn follow(
    mut on_change: impl FnMut(ButtonLayout) + Send + 'static,
) -> Option<rune::DesktopSettingWatch> {
    super::OWN_FRAME.then(|| {
        rune::desktop_setting(NAMESPACE, KEY, move |value| {
            if let Some(layout) = value.as_str() {
                on_change(ButtonLayout::parse(layout));
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::Button::{Close, Maximize, Minimize};
    use super::*;

    fn sides(layout: &str) -> (Vec<Button>, Vec<Button>) {
        let layout = ButtonLayout::parse(layout);
        (layout.left.iter().collect(), layout.right.iter().collect())
    }

    #[test]
    fn gnomes_default_is_close_alone_at_the_right() {
        assert_eq!(sides("appmenu:close"), (vec![], vec![Close]));
        assert_eq!(ButtonLayout::parse("appmenu:close"), ButtonLayout::CLOSE);
        assert_eq!(ButtonLayout::default(), ButtonLayout::CLOSE);
    }

    #[test]
    fn the_right_end_keeps_the_desktops_order() {
        assert_eq!(
            sides("appmenu:minimize,maximize,close"),
            (vec![], vec![Minimize, Maximize, Close])
        );
        assert_eq!(
            sides(":close,maximize,minimize"),
            (vec![], vec![Close, Maximize, Minimize])
        );
    }

    #[test]
    fn a_layout_on_the_left_puts_them_there() {
        assert_eq!(
            sides("close,minimize,maximize:"),
            (vec![Close, Minimize, Maximize], vec![])
        );
        assert_eq!(
            sides("close,minimize,maximize:appmenu"),
            (vec![Close, Minimize, Maximize], vec![])
        );
        // No colon names the left end only, as GTK reads it.
        assert_eq!(sides("close,maximize"), (vec![Close, Maximize], vec![]));
    }

    #[test]
    fn a_layout_may_split_them_across_both_ends() {
        assert_eq!(
            sides("close:minimize,maximize"),
            (vec![Close], vec![Minimize, Maximize])
        );
        assert_eq!(
            sides("minimize:appmenu,close"),
            (vec![Minimize], vec![Close])
        );
    }

    #[test]
    fn a_missing_minimize_or_maximize_is_left_out() {
        assert_eq!(
            sides("appmenu:maximize,close"),
            (vec![], vec![Maximize, Close])
        );
        assert_eq!(
            sides("appmenu:minimize,close"),
            (vec![], vec![Minimize, Close])
        );
        assert_eq!(sides("close,minimize:"), (vec![Close, Minimize], vec![]));
        // A layout without Close draws none: Close app stays in Commands.
        assert_eq!(
            sides(":minimize,maximize"),
            (vec![], vec![Minimize, Maximize])
        );
    }

    #[test]
    fn names_that_are_not_window_buttons_are_skipped() {
        assert_eq!(
            sides("appmenu,icon,menu:spacer,minimize,spacer,close"),
            (vec![], vec![Minimize, Close])
        );
        assert_eq!(sides("icon:close,unknown"), (vec![], vec![Close]));
        // Names are GTK's, exactly.
        assert_eq!(sides("Close:MAXIMIZE"), (vec![], vec![]));
    }

    #[test]
    fn a_layout_that_names_no_button_draws_none() {
        for layout in ["", ":", "appmenu:", "appmenu", ",,:,,", "menu:icon"] {
            assert_eq!(sides(layout), (vec![], vec![]), "{layout:?}");
        }
    }

    #[test]
    fn spaces_are_trimmed_and_a_second_mention_is_skipped() {
        assert_eq!(
            sides(" appmenu : minimize , maximize , close "),
            (vec![], vec![Minimize, Maximize, Close])
        );
        assert_eq!(
            sides("close,close:close,minimize,minimize,maximize"),
            (vec![Close], vec![Minimize, Maximize])
        );
        // Only the first colon divides the ends.
        assert_eq!(sides("close:minimize:maximize"), (vec![Close], vec![]));
    }
}
