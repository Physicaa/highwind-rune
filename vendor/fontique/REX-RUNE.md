# Vendored fontique

This is the crates.io release of `fontique` 0.12.0 (Apache-2.0 OR MIT),
patched by path from the root `Cargo.toml`. The source archive matches the
registry checksum in the original Rex Rune lockfile:
`bbf1df16263783918b7da396077521f92b729ef7c429444dfcf03581f1448b77`.

## Local patch

In `src/backend/fontconfig.rs`, `SystemFonts::family_uncached` checks the
font's primary installed family before render preparation, using the same
`FC_FAMILY` entry as the family name map. Secondary names stay aliases of the
primary family. It skips other families throughout the sorted list because
fontconfig pattern substitution, including `prepend_first`, can rank them
ahead of or between members of the requested family. Substitution, sorting
and render preparation still apply, so existing fontconfig rules for
matching and font attributes keep working.

The root Linux test `installed_family_survives_prepend_first` runs the Rex
font picker lookup in a fresh process against a private `FONTCONFIG_FILE`
and two bundled faces. The rule ranks Inter before IBM Plex Mono when
resolving `IBM Plex Mono`; unpatched fontique drops IBM Plex Mono from the
catalog. Run the test from the Rex Rune root:

```sh
cargo test --locked --bin rex-rune installed_family_survives_prepend_first
```

## Removing the patch

Once the fontique release used by Rune retains exact installed families
despite fontconfig substitution, remove this directory and the
`fontique` entry in `[patch.crates-io]`, re-resolve `Cargo.lock`, and rerun
the root regression test against the registry crate.
