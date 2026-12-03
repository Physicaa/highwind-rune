# Vendored winit

This is [anomalyco/rune](https://github.com/anomalyco/rune)'s `vendor/winit`
at `4d7069f273a20e5e68065a5542f742a06577b30b` (Apache-2.0/MIT, see `LICENSE`),
the revision Rex Rune already pins every Rune package to. `Cargo.toml` is the
normalized manifest Cargo writes for that vendored copy; it is already
standalone (no `workspace = true` fields), so it can be patched by path from
`[patch.crates-io]` in the repository's own `Cargo.toml`.

Only Rune's copy is vendored. Upstream `winit` itself is a crates.io
dependency, so the patch replaces the crates-io entry that
`[patch.crates-io]` in Rune's workspace would otherwise redirect to the git
revision.

## Local patch

**Linux XKB virtual modifiers on libxkbcommon before 1.8**
(`src/platform_impl/linux/common/xkb/state.rs`)

Rune's bump to `4d7069f2` taught winit to resolve the XKB virtual modifiers
`Alt`, `Super`, `Hyper` and `Meta` into real-modifier bitmasks once per keymap
(`ResolvedModMasks::from_keymap`), so `Hyper` on `Mod3` reports `Hyper` instead
of falsely setting `Mods::logo`.

The probe it uses asks the reverse direction: it sets a real modifier as
depressed, then calls `xkb_state_mod_index_is_active` for the *virtual*
modifier's index. Starting in 1.8, `libxkbcommon` follows the virtual
modifier's mapping to real bits in this query. On earlier versions, including
1.6 on Ubuntu 24.04 (noble), `xkb_state_mod_index_is_active` is a plain bit test
of the serialized mask. Depressing a real bit does not set the virtual bit
in that mask, since the mapping goes in the other direction. Every
virtual modifier therefore resolves to `0`, `Alt` included, and `Mods::alt` is
permanently `false`: Alt shortcuts stop matching and Alt+key is never typed into
the terminal. On 1.6 even `NumLock` reports inactive while working: `KP7`
still types `KP_7`.

The patch inverts the probe. `xkb_state_update_mask` resolves the *given* bits
forward in every released version, so setting the virtual modifier's own bit as
depressed and reading the effective mask back yields the real bits it maps
onto. Only the eight real bits are kept, since the callers compare real
modifier masks. The disjoint-bucket rules and their callers are unchanged:
`Alt` = `Mod1`, `Super` = `Mod4`, `Hyper` = `Mod3` and legacy
`Meta`-on-`Mod1` aliases all resolve as intended on older and current
library versions.

Two tests in `state.rs`'s `rex_rune_tests` module cover it. Both compile a
synthetic keymap and drive `ResolvedModMasks` directly, so neither needs an X
server or a compositor. They fail against the unpatched probe on 1.6
(`Alt` resolves to `0x0` while a held Alt produces effective mask `0x8`).
Run them from this directory:

```sh
cargo test --locked --lib rex_rune_tests --no-default-features --features x11
```

`--no-default-features --features x11` avoids `sctk-adwaita`, which only
resolves correctly inside Rune's workspace patches.

## Removing the patch

Delete this directory and restore the `winit` line in `[patch.crates-io]` of
`Cargo.toml` to the pinned Rune git revision, then re-resolve the lock.
Both this patch and the corresponding Rune patch can be dropped once the
pin includes [Rune #3435](https://github.com/anomalyco/rune/pull/3435), or
once the minimum supported `libxkbcommon` is 1.8 or newer.
