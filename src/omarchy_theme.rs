//! Highwind: the live Omarchy theme as a chrome palette and a terminal theme.
//!
//! Omarchy keeps the current theme at `~/.local/state/omarchy/current/theme/colors.toml`
//! and names each switch in `~/.local/state/omarchy/current/theme.generation`. A switch
//! replaces the whole `theme` directory (`rm -rf` then `mv`) before it writes the new
//! generation, so [`Watcher`] polls a [`Stamp`] of both instead of holding a watch on a
//! directory that is about to disappear.
//!
//! `colors.toml` is flat `key = "#rrggbb"` lines plus `mode = "dark" | "light"`. The keys
//! are resolved the way Omarchy's own `omarchy-theme-color` resolves them: the short legacy
//! names (`bg`, `fg`, …), ANSI `color0`..`color15` for themes that only define those, then
//! the semantic names (`red`, `bright_blue`, `muted`, `selection`, …). A key that is
//! missing or not a hex colour falls back the same way, and a role nothing defines is left
//! to Rex's built-in colour.
use crate::{
    chrome_theme::{
        ResolvedTheme,
        derive::{Appearance, ChromeOverrides, derive_from_terminal},
    },
    color::is_light,
    terminal_theme::{TerminalTheme, parse_hex, read_theme_file},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The chrome theme id saved in settings.
pub const CHROME_ID: &str = "omarchy";
/// The terminal theme id saved in settings (`named:highwind/omarchy`). A slash is never
/// part of a Ghostty theme file name, so this can't shadow one.
pub const TERMINAL_ID: &str = "highwind/omarchy";
/// What the pickers call it.
pub const NAME: &str = "Omarchy";

/// Where Omarchy keeps its current theme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OmarchyPaths {
    /// `~/.local/state/omarchy/current`.
    pub current: PathBuf,
}

impl OmarchyPaths {
    pub fn new(current: impl Into<PathBuf>) -> Self {
        Self {
            current: current.into(),
        }
    }

    /// `$HOME/.local/state/omarchy/current`, the path Omarchy itself hard-codes.
    pub fn from_env() -> Option<Self> {
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
        Some(Self::new(
            PathBuf::from(home).join(".local/state/omarchy/current"),
        ))
    }

    pub fn colors(&self) -> PathBuf {
        self.current.join("theme/colors.toml")
    }

    pub fn generation(&self) -> PathBuf {
        self.current.join("theme.generation")
    }

    /// What identifies the theme on disk right now.
    pub fn stamp(&self) -> Stamp {
        Stamp {
            generation: std::fs::read_to_string(self.generation())
                .ok()
                .map(|text| text.trim().to_owned()),
            colors: FileStamp::of(&self.colors()),
        }
    }

    /// The current theme, or `None` when Omarchy has no readable `colors.toml`.
    pub fn load(&self) -> Option<ResolvedTheme> {
        let text = read_theme_file(&self.colors())?;
        Colors::parse(&text).theme()
    }
}

/// The current theme for this user, if Omarchy is installed.
pub fn load_current() -> Option<ResolvedTheme> {
    OmarchyPaths::from_env()?.load()
}

/// A file as `stat` sees it through symlinks: a replaced file or directory changes its
/// inode even when the size and time happen to match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    inode: u64,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = path.metadata().ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            inode: inode(&meta),
        })
    }
}

#[cfg(unix)]
fn inode(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino() ^ meta.dev().rotate_left(32)
}

#[cfg(not(unix))]
fn inode(_: &std::fs::Metadata) -> u64 {
    0
}

/// The generation Omarchy wrote and the state of `colors.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    generation: Option<String>,
    colors: Option<FileStamp>,
}

/// Notices theme switches by polling.
pub struct Watcher {
    paths: OmarchyPaths,
    last: Option<Stamp>,
    had_theme: bool,
    missing_streak: u8,
}

impl Watcher {
    pub fn new(paths: OmarchyPaths) -> Self {
        Self {
            paths,
            last: None,
            had_theme: false,
            missing_streak: 0,
        }
    }

    /// `Some(theme)` the first time and whenever the theme changed on disk since the last
    /// call; the inner `None` means Omarchy's theme is gone or unreadable.
    /// A single missing poll while a theme was loaded is ignored so Omarchy's `rm -rf` /
    /// `mv` swap never flashes a fallback theme.
    #[allow(clippy::option_option)]
    pub fn poll(&mut self) -> Option<Option<ResolvedTheme>> {
        let stamp = self.paths.stamp();
        if self.last.as_ref() == Some(&stamp) {
            return None;
        }
        if let Some(theme) = self.paths.load() {
            self.last = Some(stamp);
            self.had_theme = true;
            self.missing_streak = 0;
            return Some(Some(theme));
        }
        if self.had_theme && self.missing_streak == 0 {
            self.missing_streak = 1;
            return None;
        }
        self.last = Some(stamp);
        self.had_theme = false;
        self.missing_streak = 0;
        Some(None)
    }
}

/// `colors.toml` after Omarchy's aliases and fallbacks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Colors {
    colors: BTreeMap<String, u32>,
    light: Option<bool>,
}

const ANSI: [&str; 16] = [
    "background",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "foreground",
    "muted",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_foreground",
];

impl Colors {
    /// Reads `key = "value"` lines (single, double or no quotes; `#` comments) and
    /// resolves them. Unknown keys and values that are not hex colours are ignored.
    pub fn parse(text: &str) -> Self {
        let mut raw = BTreeMap::new();
        let mut mode = None;
        for line in text.strip_prefix('\u{feff}').unwrap_or(text).lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(['#', '[']) {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                continue;
            }
            let value = unquote(value);
            if key == "mode" || key == "theme_type" {
                let light = match value.to_ascii_lowercase().as_str() {
                    "light" => Some(true),
                    "dark" => Some(false),
                    _ => None,
                };
                // `mode` wins over the older `theme_type`.
                if key == "mode" || mode.is_none() {
                    mode = light.or(mode);
                }
                continue;
            }
            if let Some(color) = parse_hex(value) {
                raw.insert(key.to_owned(), color);
            }
        }
        let mut colors = Self {
            colors: raw,
            light: mode,
        };
        colors.resolve();
        colors
    }

    /// `key`'s colour after resolution.
    pub fn get(&self, key: &str) -> Option<u32> {
        self.colors.get(key).copied()
    }

    /// Light or dark: `mode` when it says, otherwise judged from the background.
    pub fn is_light(&self) -> bool {
        self.light
            .unwrap_or_else(|| self.get("background").is_some_and(is_light))
    }

    /// `omarchy-theme-color`'s `resolve_theme_colors`, minus the shades it mixes for
    /// templates this client never reads.
    fn resolve(&mut self) {
        let alias = |c: &mut BTreeMap<String, u32>, key: &str, from: &str| {
            if !c.contains_key(key)
                && let Some(&color) = c.get(from)
            {
                c.insert(key.to_owned(), color);
            }
        };
        let c = &mut self.colors;
        for (key, short) in [
            ("background", "bg"),
            ("dark_background", "dark_bg"),
            ("darker_background", "darker_bg"),
            ("lighter_background", "lighter_bg"),
            ("foreground", "fg"),
            ("dark_foreground", "dark_fg"),
            ("light_foreground", "light_fg"),
            ("bright_foreground", "bright_fg"),
        ] {
            alias(c, key, short);
        }
        alias(c, "background", "color0");
        alias(c, "foreground", "color7");
        for (index, key) in [
            (1, "red"),
            (2, "green"),
            (3, "yellow"),
            (4, "blue"),
            (5, "magenta"),
            (6, "cyan"),
            (9, "bright_red"),
            (10, "bright_green"),
            (11, "bright_yellow"),
            (12, "bright_blue"),
            (13, "bright_magenta"),
            (14, "bright_cyan"),
        ] {
            alias(c, key, &format!("color{index}"));
        }
        alias(c, "magenta", "purple");
        alias(c, "bright_magenta", "bright_purple");
        for (key, from) in [
            ("light_foreground", "color7"),
            ("light_foreground", "foreground"),
            ("bright_foreground", "color15"),
            ("bright_foreground", "foreground"),
            ("lighter_background", "color0"),
            ("lighter_background", "background"),
            ("dark_foreground", "color8"),
            ("dark_foreground", "foreground"),
            ("muted", "color8"),
            ("muted", "dark_foreground"),
            ("selection", "selection_background"),
            ("selection", "color8"),
            ("selection", "color0"),
            ("selection", "background"),
            ("selection_background", "selection"),
            ("selection_foreground", "bright_foreground"),
            ("cursor", "bright_foreground"),
            ("orange", "yellow"),
        ] {
            alias(c, key, from);
        }
        for (index, key) in ANSI.iter().enumerate() {
            alias(c, &format!("color{index}"), key);
        }
        alias(c, "accent", "color4");
    }

    /// The terminal theme Omarchy's own Ghostty template writes, plus the cursor.
    pub fn terminal(&self) -> TerminalTheme {
        TerminalTheme {
            background: self.get("background"),
            foreground: self.get("foreground"),
            cursor: self.get("cursor"),
            cursor_text: self.get("background"),
            selection_background: self.get("selection_background"),
            selection_foreground: self.get("selection_foreground"),
            palette: (0u8..16)
                .filter_map(|i| Some((i, self.get(&format!("color{i}"))?)))
                .collect(),
            scheme: Some(if self.is_light() { "light" } else { "dark" }),
        }
    }

    /// What the chrome takes from the theme. Contrast is still enforced by
    /// [`derive_from_terminal`].
    pub fn chrome(&self) -> ChromeOverrides {
        ChromeOverrides {
            appearance: Some(if self.is_light() {
                Appearance::Light
            } else {
                Appearance::Dark
            }),
            ground: self.get("background"),
            card: self.get("background"),
            sidebar: self.get("dark_background"),
            popover: self.get("lighter_background"),
            ink: self.get("foreground"),
            muted: self.get("dark_foreground"),
            accent: self.get("accent"),
            accent2: self.get("magenta"),
            live: self.get("green"),
            warning: self.get("yellow"),
            danger: self.get("red"),
            terminal_selection: self.get("selection_background"),
            ..Default::default()
        }
    }

    /// The paired chrome and terminal theme, or `None` when the file named no colour.
    pub fn theme(&self) -> Option<ResolvedTheme> {
        if self.colors.is_empty() {
            return None;
        }
        let mut terminal = self.terminal();
        let palette = derive_from_terminal(&terminal, &self.chrome());
        terminal.background.get_or_insert(palette.ground);
        terminal.foreground.get_or_insert(palette.ink);
        terminal.scheme = Some(palette.scheme());
        Some(ResolvedTheme {
            palette,
            terminal,
            name: NAME.to_owned(),
        })
    }
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    // A trailing comment after a quoted value.
    let value = match value.chars().next() {
        Some(quote @ ('"' | '\'')) => value[1..]
            .split_once(quote)
            .map_or(&value[1..], |(inside, _)| inside),
        _ => value.split_once(" #").map_or(value, |(v, _)| v),
    };
    value.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKYO_NIGHT: &str = r##"mode = "dark"

accent = "#7aa2f7"
selection = "#292e42"
muted = "#414868"

background = "#1a1b26"
dark_background = "#13141c"
darker_background = "#0e0e14"
lighter_background = "#24283b"

foreground = "#a9b1d6"
dark_foreground = "#565f89"
light_foreground = "#b4bee6"
bright_foreground = "#c0caf5"

red = "#f7768e"
yellow = "#e0af68"
orange = "#eb927b"
green = "#9ece6a"
cyan = "#449dab"
blue = "#7aa2f7"
magenta = "#ad8ee6"
brown = "#75493d"

bright_red = "#ff7a93"
bright_yellow = "#ff9e64"
bright_green = "#b9f27c"
bright_cyan = "#0db9d7"
bright_blue = "#7da6ff"
bright_magenta = "#bb9af7"
"##;

    #[test]
    fn a_dark_theme_matches_omarchys_ghostty_template() {
        let colors = Colors::parse(TOKYO_NIGHT);
        assert!(!colors.is_light());
        let terminal = colors.terminal();
        // The same values Omarchy writes into its generated ghostty.conf.
        assert_eq!(terminal.background, Some(0x1a1b26));
        assert_eq!(terminal.foreground, Some(0xa9b1d6));
        assert_eq!(terminal.cursor, Some(0xc0caf5));
        assert_eq!(terminal.selection_background, Some(0x292e42));
        assert_eq!(terminal.selection_foreground, Some(0xc0caf5));
        assert_eq!(
            terminal.palette,
            [
                (0, 0x1a1b26),
                (1, 0xf7768e),
                (2, 0x9ece6a),
                (3, 0xe0af68),
                (4, 0x7aa2f7),
                (5, 0xad8ee6),
                (6, 0x449dab),
                (7, 0xa9b1d6),
                (8, 0x414868),
                (9, 0xff7a93),
                (10, 0xb9f27c),
                (11, 0xff9e64),
                (12, 0x7da6ff),
                (13, 0xbb9af7),
                (14, 0x0db9d7),
                (15, 0xc0caf5),
            ]
        );
        assert_eq!(terminal.scheme, Some("dark"));

        let theme = colors.theme().unwrap();
        assert_eq!(theme.name, "Omarchy");
        assert!(theme.palette.dark);
        assert_eq!(theme.palette.ground, 0x1a1b26);
        assert_eq!(theme.terminal, terminal);
    }

    #[test]
    fn a_light_theme_says_so_and_a_missing_mode_reads_the_background() {
        let light = Colors::parse(
            "mode = 'light'\nbackground = \"#faf4ed\"\nforeground = \"#575279\"\naccent = \"#286983\"\n",
        );
        assert!(light.is_light());
        let theme = light.theme().unwrap();
        assert!(!theme.palette.dark);
        assert_eq!(theme.terminal.scheme, Some("light"));
        assert_eq!(theme.palette.ground, 0xfaf4ed);

        let judged = Colors::parse("background = \"#ffffff\"\nforeground = \"#000000\"\n");
        assert!(judged.is_light(), "no mode: the background decides");
        let dark = Colors::parse("background = \"#000000\"\n");
        assert!(!dark.is_light());
        let older = Colors::parse("theme_type = \"light\"\nbackground = \"#000000\"\n");
        assert!(older.is_light(), "the older theme_type key still counts");
    }

    #[test]
    fn missing_keys_fall_back_like_omarchy() {
        // A legacy theme with only ANSI names.
        let legacy = Colors::parse(
            "color0 = \"#101010\"\ncolor1 = \"#aa0000\"\ncolor4 = \"#0000aa\"\n\
             color7 = \"#cccccc\"\ncolor8 = \"#555555\"\ncolor15 = \"#ffffff\"\n",
        );
        assert_eq!(legacy.get("background"), Some(0x101010));
        assert_eq!(legacy.get("foreground"), Some(0xcccccc));
        assert_eq!(legacy.get("red"), Some(0xaa0000));
        assert_eq!(legacy.get("accent"), Some(0x0000aa), "accent from color4");
        assert_eq!(legacy.get("muted"), Some(0x555555));
        assert_eq!(legacy.get("bright_foreground"), Some(0xffffff));
        assert_eq!(legacy.get("cursor"), Some(0xffffff));
        assert_eq!(
            legacy.get("selection"),
            Some(0x555555),
            "selection from color8"
        );

        // Short names, and purple for magenta.
        let short = Colors::parse("bg = \"#222222\"\nfg = \"#dddddd\"\npurple = \"#884488\"\n");
        assert_eq!(short.get("background"), Some(0x222222));
        assert_eq!(short.get("foreground"), Some(0xdddddd));
        assert_eq!(short.get("magenta"), Some(0x884488));
        assert_eq!(short.get("color5"), Some(0x884488));
        assert_eq!(short.get("selection_foreground"), Some(0xdddddd));

        // Roles nobody defined stay Rex's: no invented ANSI colours.
        let bare = Colors::parse("background = \"#202020\"\n");
        let terminal = bare.terminal();
        assert_eq!(
            terminal.palette.iter().map(|&(i, _)| i).collect::<Vec<_>>(),
            [0],
            "only background, as color0"
        );
        let theme = bare.theme().unwrap();
        assert!(theme.terminal.foreground.is_some(), "derived ink");

        assert!(Colors::parse("").theme().is_none());
        assert!(
            Colors::parse("# nothing\nmode = \"dark\"\n")
                .theme()
                .is_none()
        );
    }

    #[test]
    fn invalid_values_are_ignored() {
        let colors = Colors::parse(
            "background = \"#1a1b26\"\nforeground = \"not a colour\"\nred = \"#12345\"\n\
             green = \"#zzzzzz\"\nblue = \"#abc\" # short hex\nweird key = \"#ffffff\"\n\
             [section]\nyellow = 0xffcc00\n",
        );
        assert_eq!(colors.get("background"), Some(0x1a1b26));
        assert_eq!(
            colors.get("foreground"),
            None,
            "no color7 either, so it stays unset"
        );
        assert_eq!(colors.get("red"), None);
        assert_eq!(colors.get("green"), None);
        assert_eq!(colors.get("blue"), Some(0xaabbcc));
        assert_eq!(colors.get("yellow"), None);
        assert!(colors.get("weird key").is_none());
    }

    #[test]
    fn the_watcher_notices_a_directory_swap_and_a_rewrite() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("current");
        let paths = OmarchyPaths::new(&current);
        let mut watcher = Watcher::new(paths.clone());

        // Omarchy not installed: one report of nothing, then quiet.
        assert!(matches!(watcher.poll(), Some(None)));
        assert!(watcher.poll().is_none());

        // Install a theme, the way omarchy-theme-set does: next dir, swap, generation.
        let swap = |colors: &str, generation: &str| {
            let next = root.path().join("next-theme");
            std::fs::create_dir_all(&next).unwrap();
            std::fs::write(next.join("colors.toml"), colors).unwrap();
            std::fs::create_dir_all(&current).unwrap();
            let theme = current.join("theme");
            if theme.exists() {
                std::fs::remove_dir_all(&theme).unwrap();
            }
            std::fs::rename(&next, &theme).unwrap();
            std::fs::write(current.join("theme.generation"), generation).unwrap();
        };
        swap(TOKYO_NIGHT, "1-100\n");
        let first = watcher.poll().expect("changed").expect("a theme");
        assert_eq!(first.palette.ground, 0x1a1b26);
        assert!(watcher.poll().is_none(), "nothing changed");

        swap(
            "mode = \"light\"\nbackground = \"#faf4ed\"\nforeground = \"#575279\"\n",
            "2-200\n",
        );
        let second = watcher.poll().expect("changed").expect("a theme");
        assert!(!second.palette.dark);
        assert_eq!(second.palette.ground, 0xfaf4ed);

        // A rewrite in place with the same generation still counts (size changes).
        std::fs::write(
            current.join("theme/colors.toml"),
            "mode = \"light\"\nbackground = \"#ffffff\"\nforeground = \"#111111\"\naccent = \"#0055aa\"\n",
        )
        .unwrap();
        let third = watcher.poll().expect("changed").expect("a theme");
        assert_eq!(third.palette.ground, 0xffffff);

        // Through a symlinked current directory too.
        #[cfg(unix)]
        {
            let link = root.path().join("link");
            std::os::unix::fs::symlink(&current, &link).unwrap();
            assert_eq!(
                OmarchyPaths::new(&link).load().unwrap().palette.ground,
                0xffffff
            );
        }

        // Theme removed: a single transient miss (mid rm-rf/mv swap) is absorbed,
        // and the second consecutive miss reports it gone once.
        std::fs::remove_dir_all(current.join("theme")).unwrap();
        assert!(watcher.poll().is_none(), "absorb one transient swap poll");
        assert!(matches!(watcher.poll(), Some(None)));
        assert!(watcher.poll().is_none());
    }
}
