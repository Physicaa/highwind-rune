# Vendored Rune

`crates/rune` is [anomalyco/rune](https://github.com/anomalyco/rune) at
`620d56244a984a620395381f599833ab6e4361cb` (MIT, see `LICENSE`). Its `Cargo.toml`
expands inherited package fields and dependencies, pins internal dependencies
to that revision, and drops the standalone crate's workspace lint reference.
All other Rune crates and the nine upstream registry patches, `winit`
included, come from the same git revision.

Rex Rune enables `accessibility`, `dbus`, `metal-backend`, `ogg-audio`, `svg`,
`tooling` and `x11`. It does not use Hunspell or Rune's default embedded faces.
The app supplies the OpenCode theme's fonts; this also keeps `rune-text`
from expecting sibling Rune assets in Nix's flat vendor tree. `tooling` keeps `--snap`,
`--script`, and `--tree` available in release builds. Hunspell is opt-in on
both Linux and wasm. `x11` has been a feature of its own, on by default
upstream, since `a3a375c8`; Rex names its features one by one, so without it
there would be no X11 windows, X11 window menu or X11 drag-out. Since
`4d7069f2` a Wayland window can copy and paste through its `wl_data_device`
where the compositor has no data control (GNOME). With `x11` on, as in Rex,
Rune skips the window clipboard hold whenever `DISPLAY` is set without checking
reachability (`window/host/stepping.rs`), so Rex can use the window clipboard
on Wayland without data control when `DISPLAY` is unset; a stale `DISPLAY`
skips that fallback. Since `fa69e1fa`
([#3435](https://github.com/anomalyco/rune/pull/3435)) upstream probes XKB
virtual modifiers forward, which works on libxkbcommon before 1.8, in both
`src/input/xkb_mods.rs` and its `winit`, so Rex patches neither any more.

To refresh the copy: replace `crates/rune` with upstream's at the new revision,
expand `workspace = true` in its `Cargo.toml` from upstream's workspace table
(internal crates become git dependencies at that revision), drop its `[lints]`
table, then re-apply the patches below. The patched tests run in an upstream
checkout with this `src/` copied over it: `cargo test -p rune --lib` filtered to
`window::present`, `present_mode`, `titlebar`, `ime_purpose`,
`platform::preferences`, `caret_blink`, `text_scale` and `cold_tests` (the
`Tx` size guard, which `Tx::system_dark` must stay within). Run them with the
desktop's session bus out of reach
(`DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/rex-no-bus`): upstream's
`the_desktops_layout_is_kept_and_a_new_one_is_reported` expects the default
button layout, and an earlier test in the set starts the settings portal
listener, which stores the desktop's own layout. Unsetting the variable is not
enough, since zbus then finds the bus under `/run/user/<uid>/bus`. At
`620d5624` the 98 filtered tests passed that way. With the bus in reach on a
desktop holding a Close-only layout, that one test passed alone but failed in
the set, even with one test thread, so keep the bus out.

## Local patches

- **System appearance in `Tx`:** native host events already update `Cx::system_dark`
  and wake the frame. `Tx::system_dark` gives the same snapshot to `AppSpec::poll`
  so Rex Rune can change its workspace palette and terminal declaration before
  the view commits, without starting a second platform listener. The snapshot
  lives in `src/el/tx.rs`, the getter follows upstream's split into
  `src/el/tx/appearance.rs`, and `src/runtime/frame/latch.rs` populates it.
- **Presentation override:** upstream [#2681](https://github.com/anomalyco/rune/pull/2681)
  chooses Mailbox when a frame-callback-paced Wayland surface advertises it,
  including paced overlays, and AutoVsync otherwise by default. Rune's
  `App::vsync(false)`, now honoured on every desktop platform, still selects
  AutoNoVsync for an absent, automatic, invalid or unsupported override.
  `RUNE_PRESENT_MODE`
  (`auto`, `fifo`, `fifo-relaxed`, `mailbox`, `immediate`) overrides that
  choice only for native top-level windows. Creation, recovery, reattachment
  and Windows CPU-to-GPU handover use the capabilities Rune already queried.
  Embedded surfaces and overlays always keep upstream policy.
  The Rex-only `src/window/present.rs` implements the override;
  `src/window/surface.rs` and the `top_level` field of upstream's shared
  `SurfaceParams` in `src/window/surface/setup.rs` scope it: native windows set
  it in `src/window/host/create/{gpu,surface}.rs` and
  `src/window/host/gpu_loss.rs`, overlays clear it in `src/overlay/surface.rs`,
  and `src/window/win32/handover{.rs,/thread.rs}` asks for it directly. In
  `handover.rs` that is only the `surface_config_scoped` import, beside
  upstream's `CpuLastFrame` and the two-argument `should_count_drift` from
  `4d7069f2`; the call in `handover/thread.rs` passes `top_level = true`.
  `src/window/mod.rs` and `src/lib.rs` expose `PresentChoice` and
  `choose_present` for Rex's tests. `present_mode` and
  `present_mode_with`, and the `ALLOW_NO_VSYNC` constant they read (already
  false there), are also compiled on wasm so the platform-independent
  test API can reuse Rune's policy. Surface configuration and environment
  reads still compile only on native targets.
- **IME purpose read-back:** `Runtime::ime_purpose` reports the content purpose
  sent with the frame's `ime_area` (`El::ime_purpose`), beside the public
  `ime_area` field, so Rex's headless tests can check that the terminal caret
  advertises `ImePurpose::Terminal` and text fields keep `Normal`. Read-only;
  nothing in Rune's behaviour changes. File: `src/runtime/api/elements.rs`.
- **Optional GSettings session-bus loss ([#79](../../docs/investigations/79-session-bus-loss.md)):**
  clear GIO's exit-on-close flag before creating GSettings in the shared
  preference reader. This now covers animation, double-click interval, contrast,
  text scale, colour scheme and caret blink fallbacks. Retain one owned shared connection
  reference for the backend's deferred acquisition and release the previous reference outside
  the mutex. An unavailable or closed bus leaves the preference unavailable.
  No retries or changes to the Settings portal or notification workers. Files:
  `src/platform/preferences.rs` and its safety comments in `src/platform/text_scale.rs`
  and `src/platform/caret_blink.rs`.
  Upstream's `leave_preferences_to_app()` skips these reads
  altogether, but with them the desktop's appearance, contrast, text scale and
  blink rate that Rex follows, so Rex does not call it and the guard stays.
- **Native titlebar interactions (partly upstream):** top-level mouse moves
  handled by Rune outside macOS still wait for travel of more than 3 pt on
  either axis. The patched test in `src/window/host/draw_tests.rs` checks
  that 3 pt emits no drag and 4 pt emits one. Upstream's press state machine
  now handles release, focus loss and double-click pairing. AppKit still starts
  moves on mouse-down; touch, Windows non-client hit testing and native edge
  resizing keep upstream policy. The implementation is in `src/runtime/input/titlebar.rs`
  and `Host::from_app` in `src/window/host/init.rs` (moved out of
  `src/window/host.rs` upstream).
  Bare-region window menus no longer need a patch: X11 opens on release when
  the WM supports the menu, Wayland on press while the compositor serial is valid.
