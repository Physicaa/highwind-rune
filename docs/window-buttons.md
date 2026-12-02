# Window buttons from the desktop's button layout (#229)

Status: implemented for Linux, checked on 2026-12-01 (PST) against Rune `8a40d595`.
Requested by @nemofq in [#229](https://github.com/shuv1337/rex-rune/issues/229).

On Linux Rex draws the window's frame itself, and until now its toolbar ended in Close
alone whatever the desktop said. The toolbar now draws the buttons the desktop's button
layout names, at the end it names:

![Toolbars for six states](images/window-buttons.png)

Top to bottom at 1024 pt: `appmenu:close` (GNOME's default, and what Rex draws where no
desktop names a layout), `appmenu:minimize,maximize,close`, `close,minimize,maximize:appmenu`,
`close:minimize,maximize`, `appmenu:maximize,close`, and all three in a maximized window.
The first four layouts at the 640 pt minimum, then the same four with a key mode and a
receiving download in the bar:

![Toolbars at the minimum width](images/window-buttons-minimum.png)

## What it does

- The layout is GNOME's `org.gnome.desktop.wm.preferences` `button-layout`, read through the
  desktop's Settings portal (`org.freedesktop.portal.Settings`) with Rune's public
  `rune::desktop_setting`, on X11 and Wayland alike. The portal's `SettingChanged` signal
  moves the buttons while Rex runs. Rex makes no GSettings call of its own for this.
- The left list is drawn at the toolbar's left end, before the sidebar toggle, and the right
  list at its right end, each in the desktop's order. A layout may split the buttons across
  both ends. Names that are not window buttons (`appmenu`, `icon`, `menu`, `spacer`) are
  skipped, as is a button's second mention. A layout that names no button draws none.
- The buttons are Rex's own, in the toolbar's style, not the desktop's. The end button's hit
  area runs to the window's corner, and that corner is the button's, not a resize band's.
- A button the window system says the window cannot use is left out, as GTK leaves it out
  of a header bar (`Cx::window_actions`: `xdg_toplevel` `wm_capabilities` on Wayland,
  `_NET_WM_ALLOWED_ACTIONS` on X11). A window system that does not say counts as yes.
- Maximize becomes Restore once the window system confirms the window is maximized.
- The buttons' width is reserved before the rest of the bar is sized. What they take beyond
  Close alone comes off the width the bar's thresholds read (`Workspace::bar_room`), so a
  bar that is wide with Close alone can be narrow with three buttons: the mode chip drops
  its `mode` word and the download chip its file name sooner. Where even the floors do not
  fit, the identity chip gives up its words, down to the host's icon and the chevron, and
  then the mode chip gives up to 16 pt, so no button leaves the window at 640 pt.
- A chip or tab track that is absent is no longer an empty element in the bar, which took
  an 8 pt gap each. This applies with Close alone too: the tabs get that room, and a chip
  sits 8 pt closer to the one before it. The macOS title row is unchanged.
- A layout change reveals the active tab again in its narrower or wider strip.
- A top corner belongs to its button only while the toolbar is drawn. With the toolbar
  hidden, or waiting for the pointer, both corners resize the window.
- Where no portal answers the key, Rex keeps Close alone at the right, as before.
- macOS keeps the system's traffic lights and Windows keeps Close alone; neither reads a
  layout.

## Decision: Rex's own frame, not Rune's `Titlebar`

The issue suggested moving Linux to Rune's `Titlebar`, as macOS uses. Rune `8a40d595` was
read for what that would do on each window system:

| | Rune `Titlebar` on Linux | Rex's own frame with the layout (chosen) |
| --- | --- | --- |
| GNOME on Wayland (no `xdg-decoration`) | Rune's frame: round buttons from the layout, drag, resize band | Rex's buttons from the layout, drag, resize bands |
| KDE Plasma, Sway, Hyprland on Wayland | The compositor's frame comes back above the toolbar | Unchanged: borderless, Rex's chrome |
| X11, any window manager | The window manager's title bar comes back above the toolbar | Unchanged, and GNOME on X11 gets the layout too |
| Toolbar hidden or shown on hover | Rune pins its buttons over the terminal unless Rex also adds a title strip | Unchanged: the buttons come and go with the toolbar |
| Where the layout is read | Wayland sessions only, portal only | X11 and Wayland, portal only |
| Rune patches needed | None | None |

Rune decides once per process, when the first window is made, whether a `Titlebar` window
gets Rune's frame: only on Wayland where the compositor has no
`zxdg_decoration_manager_v1`. A borderless window ignores `Titlebar`, and the choice is not
known before the window exists, so Rex cannot take Rune's frame on GNOME and keep its own
elsewhere without probing the compositor itself. Taking `Titlebar` everywhere would give
back a second title bar on every desktop but GNOME's Wayland session, undo the borderless
Linux window for those users, and still need new chrome for the hidden-toolbar modes.

The other things the issue asked for already come from `.window_drag()` on the toolbar in a
borderless window: a drag moves the window (after the 3 pt threshold of the vendored
patch), a double click maximizes or restores, and a right click opens the window menu where
the window manager offers one. None of that changed.

## Checks

- `src/app/platform/chrome/buttons.rs`: layout parsing (default, right, left, split, missing
  buttons, names that are not buttons, empty layouts, spaces and repeats).
- `src/app/window_controls_tests.rs`: headless placement and behaviour. The default and
  GNOME's default leave every rect where it was; right, left and split layouts; missing
  buttons; buttons the window system rules out; presses and the Restore label; the 640 pt
  minimum and 125% zoom in an 800 pt window; a system-framed window and the macOS title row
  draw none; each end's divider under its own key; a hidden
  or hover toolbar takes the buttons and their corners with it and gives them back when
  revealed; a layout change reveals the active tab.
- `src/app/key_mode_tests.rs` and `src/app/prompt_tests.rs`: the crowded-bar checks run
  under the default, right, left and split layouts. A key mode with a pending sequence, a
  receiving download, a waiting question, a long host name, sidebar tabs and 150% zoom
  leave every button in the window and the drag space whole, at 640 pt and up. One test
  pins the review's case: more tabs than the strip holds, a mode and a download or a
  sequence at 640×480 under the right, left and split layouts, with Number tabs off and
  on. Numbered pills are wider, but the bar reserves the strip's arrows, not its pills.
- `window_buttons_draw`: real-font captures, run individually with `REX_TEST_SNAP_DIR`
  (`REX_M229_MINIMUM=1` for 640×480), twenty-one states each: the layouts, the crowded
  bars, and both again with Number tabs on (#227). The images above are crops of its
  output.
- `scripts/window-controls-private.py`: real input on private desktops with a private bus,
  a stand-in Settings portal that serves and signals the key, and a private Rex server
  (`0.1.0-snapshot.2714`).
  - Xvfb 21.1.26 with Openbox 3.6.1: Maximize maximizes and then restores, a double click
    on the toolbar's drag space does the same, Minimize iconifies, a signalled change to a
    left layout moves the buttons without a restart, Maximize works there, and Close ends
    the client with status 0.
  - Headless sway 1.12: sway offers one window capability (full screen), so with all three
    buttons named a screenshot shows Close alone, and a click in the corner ends the client.

## Limits

- Not run on a real GNOME, KDE Plasma or Hyprland session. The portal in the script stands
  in for GNOME's; Mutter and KWin themselves were not exercised.
- KDE Plasma keeps its button layout in `kwinrc`, which its Settings portal does not serve,
  so Plasma shows Close alone. Reading `kwinrc` is not implemented.
- A desktop with no Settings portal, or a portal without GNOME's key, shows Close alone.
- The layout arrives from the portal after launch, so the first frames can show Close alone
  before the other buttons appear.
- Only Linux reads a layout: Rune's Settings portal reader is Linux-only, so the BSDs keep
  Close alone.
- Rex's resize bands do not yet leave out the sides a compositor has tiled, which Rune's own
  frame does.
- The window menu on a right click was not exercised: Openbox does not advertise it and sway
  does not offer it.
