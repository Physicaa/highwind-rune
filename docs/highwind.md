# Highwind additions

Highwind Rune is Rex Rune with what Highwind needs on an Omarchy desktop. Everything here
works against a stock Rex server, keeps upstream's themes and behaviour, and lives in a few
files so merges from `shuv1337/rex-rune` stay simple.

Build it like upstream (Zig 0.17.x from `mise install`):

```sh
cargo build --locked --bin highwind-rune
```

`highwind-rune` is the same app as `rex-rune`: `src/bin/highwind-rune.rs` includes
`src/main.rs`. Upstream's `rex-rune` binary, scripts and tests are unchanged.

## Live Omarchy theme

`src/omarchy_theme.rs` reads `~/.local/state/omarchy/current/theme/colors.toml` and
resolves its keys the way Omarchy's `omarchy-theme-color` does (`bg`/`fg` short names, ANSI
`color0`..`color15`, then `red`, `bright_blue`, `muted`, `selection`, `mode`, …). A missing
key or a value that isn't a hex colour falls back along the same chain; a role nothing
defines stays Rex's own colour.

- **Chrome:** Settings → Theme lists **Omarchy** (group "Omarchy") once Omarchy has a
  theme. Its id in settings is `omarchy`.
- **Terminal:** the terminal theme picker lists **Omarchy** (`named:highwind/omarchy`), and
  *Follow chrome* with the Omarchy chrome declares the same colours. The terminal palette
  is Omarchy's own Ghostty template: `color0` = background, 1–6 the named colours,
  7 foreground, 8 `muted`, 9–15 the bright ones.
- **Live:** a `highwind-watch` thread polls `theme.generation` and `colors.toml` (inode,
  size, time) every 750 ms. Omarchy replaces the whole `theme` directory on a switch, so a
  poll is more reliable than a watch on a directory that is about to disappear. A switch
  recolours the chrome and re-declares the terminal theme without a restart. If Omarchy's
  theme goes away, a saved Omarchy choice shows Midnight, as a missing imported theme does,
  and comes back when the file does.

## Highwind projects in the sidebar

`src/highwind_projects.rs` reads Highwind's registry: `$HIGHWIND_REGISTRY`, else
`$XDG_CONFIG_HOME/highwind/projects.json`, else `~/.config/highwind/projects.json`
(format version 1; extra fields are ignored). The file is only read, never written.

A session belongs to a project when its label starts with `<slug> · ` (Highwind's P3 rule,
by prefix). The sidebar then lists, for each host on this machine (`unix://`):

1. each project with sessions, in the registry's order, its sessions under it in the
   server's order, each row showing the thread title without the prefix;
2. **Sin proyecto** with the rest.

Rows are the ordinary session rows: click, the session menu (rename edits the full label),
close, drag to reorder within a project group and the switcher's search all work as before. Without a registry, with
no projects, or when no session matches, the sidebar is the usual flat list. Remote hosts
keep the flat list: the registry is the file of the host that serves it, and this client can
read only its own. The file is polled like the theme, so edits from the bar show up live.

## Decisions (2026-12-04)

- **H1 · Polling.** One thread, 750 ms, two `stat`s and a 25-byte read. No new dependency
  and no watch to re-arm after Omarchy's directory swap.
- **H2 · Omarchy as an import, not a preset.** It joins `ThemeLibrary` beside `custom:` and
  `ghostty:` themes, so upstream's built-in catalogue and its tests are untouched.
- **H3 · Tests never read the user's files.** The workspace starts with no registry and no
  Omarchy theme; only the watcher in `app::run` reads them.
- **H4 · "Sin proyecto".** The group name comes from Highwind's P3. The rest of the UI keeps
  upstream's English.
- **H5 · Local hosts only** for project grouping (see above).
- **Not yet:** P3's second step, mapping by `process.foreground.cwd` when the label has no
  prefix.
