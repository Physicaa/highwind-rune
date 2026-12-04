//! Highwind: the project registry (`~/.config/highwind/projects.json`) and which project a
//! Rex session belongs to.
//!
//! The registry is the one Highwind's bar writes (`docs/specs/projects-registry.md` in
//! Highwind). This client only reads it. Its path is `$HIGHWIND_REGISTRY` when set, else
//! `$XDG_CONFIG_HOME/highwind/projects.json`, else `~/.config/highwind/projects.json`.
//!
//! A session belongs to a project when its label starts with `<slug> · ` (Highwind's P3
//! rule, by prefix; Highwind never relabels sessions). A missing file is an empty registry,
//! and so is one that can't be read: the sidebar then shows its ordinary flat list.
use serde::Deserialize;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Between a project's slug and a thread's title in a session label.
pub const SEPARATOR: &str = " · ";
/// The registry format this client reads.
pub const VERSION: u64 = 1;
/// A registry is a small hand-sized file; anything past this is not one.
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub slug: String,
    pub name: String,
}

impl Project {
    /// The thread title of a session `label` in this project, or `None` when the label is
    /// not this project's.
    pub fn title<'a>(&self, label: &'a str) -> Option<&'a str> {
        label
            .strip_prefix(self.slug.as_str())?
            .strip_prefix(SEPARATOR)
    }
}

/// The projects, in the file's order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    pub projects: Vec<Project>,
}

#[derive(Deserialize)]
struct File {
    version: Option<u64>,
    #[serde(default)]
    projects: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Entry {
    slug: String,
    name: String,
}

impl Registry {
    /// The registry in `text`. A file of another version, or one that is not JSON, is an
    /// error; a single project without a valid slug or name is skipped, as is a second
    /// project with a slug already taken.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let file: File = serde_json::from_str(text)?;
        anyhow::ensure!(
            file.version == Some(VERSION),
            "unsupported registry version {:?}",
            file.version
        );
        let mut projects: Vec<Project> = Vec::new();
        for value in file.projects {
            let Ok(entry) = serde_json::from_value::<Entry>(value) else {
                continue;
            };
            let name = entry.name.trim();
            if !valid_slug(&entry.slug)
                || name.is_empty()
                || name.chars().any(char::is_control)
                || projects.iter().any(|p| p.slug == entry.slug)
            {
                continue;
            }
            projects.push(Project {
                slug: entry.slug,
                name: name.to_owned(),
            });
        }
        Ok(Self { projects })
    }

    /// The registry at `path`; missing, unreadable or malformed reads as empty.
    pub fn load(path: &Path) -> Self {
        read(path)
            .and_then(|text| Self::parse(&text).ok())
            .unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.projects.is_empty()
    }

    /// The project a session `label` belongs to and the thread title after its prefix.
    /// The longest matching slug wins, so `web · x` never goes to a project `w` whose
    /// label happened to contain it.
    pub fn project_of<'a>(&self, label: &'a str) -> Option<(usize, &'a str)> {
        self.projects
            .iter()
            .enumerate()
            .filter_map(|(index, project)| Some((index, project.title(label)?)))
            .max_by_key(|(index, _)| self.projects[*index].slug.len())
    }

    /// Items in groups: one per project with at least one item, in the registry's order,
    /// then the items with no project. Within a group items keep their order. `None` when
    /// no item matched any project, so the caller keeps its flat list.
    pub fn group<'a, T>(
        &'a self,
        items: impl IntoIterator<Item = T>,
        label: impl Fn(&T) -> &str,
    ) -> Option<Vec<Group<'a, T>>> {
        let mut groups: Vec<Group<'a, T>> = self
            .projects
            .iter()
            .map(|project| Group {
                project: Some(project),
                items: Vec::new(),
            })
            .collect();
        let mut rest = Group {
            project: None,
            items: Vec::new(),
        };
        for item in items {
            match self.project_of(label(&item)) {
                Some((index, _)) => groups[index].items.push(item),
                None => rest.items.push(item),
            }
        }
        groups.retain(|g| !g.items.is_empty());
        if groups.is_empty() {
            return None;
        }
        if !rest.items.is_empty() {
            groups.push(rest);
        }
        Some(groups)
    }
}

/// A project's items, or with `project: None` the ones with no project.
#[derive(Debug, PartialEq, Eq)]
pub struct Group<'a, T> {
    pub project: Option<&'a Project>,
    pub items: Vec<T>,
}

/// Highwind's slug rule: lowercase letters and digits in hyphen-separated runs, up to 40.
pub fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 40
        && slug.split('-').all(|run| {
            !run.is_empty()
                && run
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Where the registry is for this process.
pub fn registry_path() -> Option<PathBuf> {
    registry_path_from(|key| std::env::var_os(key))
}

fn registry_path_from(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let var = |key: &str| var(key).filter(|v| !v.is_empty());
    if let Some(path) = var("HIGHWIND_REGISTRY") {
        return Some(PathBuf::from(path));
    }
    var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|config| config.join("highwind/projects.json"))
}

fn read(path: &Path) -> Option<String> {
    use std::io::Read;
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Notices changes to the registry file by polling, as the bar's writes replace it
/// atomically.
pub struct Watcher {
    path: PathBuf,
    last: Option<Option<(u64, Option<SystemTime>)>>,
}

impl Watcher {
    pub fn new(path: PathBuf) -> Self {
        Self { path, last: None }
    }

    /// `Some(registry)` the first time and whenever the file changed since the last call.
    pub fn poll(&mut self) -> Option<Registry> {
        let stamp = self
            .path
            .metadata()
            .ok()
            .map(|meta| (file_id(&meta), meta.modified().ok()));
        if self.last.as_ref() == Some(&stamp) {
            return None;
        }
        self.last = Some(stamp);
        Some(Registry::load(&self.path))
    }
}

#[cfg(unix)]
fn file_id(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino() ^ meta.len().rotate_left(32)
}

#[cfg(not(unix))]
fn file_id(meta: &std::fs::Metadata) -> u64 {
    meta.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = r#"{
        "version": 1,
        "projects": [
            { "slug": "highwind", "name": "Highwind", "folder": "~/highwind", "agent": "claude" },
            { "slug": "querco-sistemas", "name": "Querco · sistemas", "folder": "~/q",
              "agent": "claude", "t3": { "projectId": "x" } },
            { "slug": "web", "name": "Web", "folder": "~/w", "agent": "codex" },
            { "slug": "web-admin", "name": "Web admin", "folder": "~/wa", "agent": "pi" }
        ]
    }"#;

    fn names(registry: &Registry) -> Vec<&str> {
        registry.projects.iter().map(|p| p.slug.as_str()).collect()
    }

    #[test]
    fn reads_the_bars_registry_and_ignores_extra_fields() {
        let registry = Registry::parse(REGISTRY).unwrap();
        assert_eq!(
            names(&registry),
            ["highwind", "querco-sistemas", "web", "web-admin"]
        );
        assert_eq!(registry.projects[1].name, "Querco · sistemas");
    }

    #[test]
    fn bad_projects_are_skipped_and_a_bad_file_is_an_error() {
        let registry = Registry::parse(
            r#"{"version":1,"projects":[
                {"slug":"Mi App","name":"x"},
                {"slug":"ok","name":"  "},
                {"slug":"-bad","name":"x"},
                {"slug":"a--b","name":"x"},
                {"name":"no slug"},
                {"slug":"fine","name":"Fine"},
                {"slug":"fine","name":"Duplicate"},
                42
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            registry.projects,
            [Project {
                slug: "fine".into(),
                name: "Fine".into()
            }]
        );
        assert!(Registry::parse("{").is_err());
        assert!(Registry::parse(r#"{"version":2,"projects":[]}"#).is_err());
        assert!(Registry::parse(r#"{"projects":[]}"#).is_err());
        assert!(
            Registry::parse(r#"{"version":1}"#).unwrap().is_empty(),
            "no projects yet"
        );
    }

    #[test]
    fn a_missing_or_malformed_file_is_an_empty_registry() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Registry::load(&dir.path().join("missing.json")).is_empty());
        let broken = dir.path().join("broken.json");
        std::fs::write(&broken, "not json").unwrap();
        assert!(Registry::load(&broken).is_empty());
        assert!(Registry::load(dir.path()).is_empty(), "a directory");
        let good = dir.path().join("projects.json");
        std::fs::write(&good, REGISTRY).unwrap();
        assert_eq!(Registry::load(&good).projects.len(), 4);
    }

    #[test]
    fn sessions_map_by_slug_prefix() {
        let registry = Registry::parse(REGISTRY).unwrap();
        fn slug_and_title<'a>(
            registry: &'a Registry,
            label: &'a str,
        ) -> Option<(&'a str, &'a str)> {
            registry
                .project_of(label)
                .map(|(i, title)| (registry.projects[i].slug.as_str(), title))
        }
        let of = |label: &'static str| slug_and_title(&registry, label);
        assert_eq!(of("highwind · fix login"), Some(("highwind", "fix login")));
        assert_eq!(
            of("querco-sistemas · facturas · marzo"),
            Some(("querco-sistemas", "facturas · marzo"))
        );
        assert_eq!(of("web-admin · roles"), Some(("web-admin", "roles")));
        assert_eq!(of("web · home"), Some(("web", "home")));
        assert_eq!(of("highwind"), None, "no separator");
        assert_eq!(of("highwind - x"), None, "a different separator");
        assert_eq!(of("Highwind · x"), None, "slugs are lowercase");
        assert_eq!(of("hw-test-highwind · x"), None, "test sessions stay apart");
        assert_eq!(of("my highwind · x"), None, "a prefix, not a substring");
        assert_eq!(of("highwind · "), Some(("highwind", "")));
    }

    #[test]
    fn grouping_keeps_order_and_falls_back_to_flat() {
        let registry = Registry::parse(REGISTRY).unwrap();
        let labels = [
            "web · b",
            "scratch",
            "highwind · a",
            "web · c",
            "highwind · d",
            "other",
        ];
        let groups = registry.group(labels, |l| l).unwrap();
        let shape: Vec<(Option<&str>, Vec<&str>)> = groups
            .iter()
            .map(|g| (g.project.map(|p| p.slug.as_str()), g.items.clone()))
            .collect();
        assert_eq!(
            shape,
            [
                (Some("highwind"), vec!["highwind · a", "highwind · d"]),
                (Some("web"), vec!["web · b", "web · c"]),
                (None, vec!["scratch", "other"]),
            ]
        );
        let all_matched = registry.group(["web · x"], |l| l).unwrap();
        assert_eq!(all_matched.len(), 1, "no empty Sin proyecto group");

        assert!(registry.group(["scratch", "other"], |l| l).is_none());
        assert!(Registry::default().group(["web · x"], |l| l).is_none());
    }

    #[test]
    fn the_path_follows_the_override_then_xdg_then_home() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                vars.iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        assert_eq!(
            registry_path_from(env(&[
                ("HIGHWIND_REGISTRY", "/tmp/r.json"),
                ("XDG_CONFIG_HOME", "/x"),
                ("HOME", "/h"),
            ])),
            Some(PathBuf::from("/tmp/r.json"))
        );
        assert_eq!(
            registry_path_from(env(&[("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/highwind/projects.json"))
        );
        assert_eq!(
            registry_path_from(env(&[
                ("HIGHWIND_REGISTRY", ""),
                ("XDG_CONFIG_HOME", "relative"),
                ("HOME", "/h"),
            ])),
            Some(PathBuf::from("/h/.config/highwind/projects.json"))
        );
        assert_eq!(registry_path_from(env(&[])), None);
    }

    #[test]
    fn the_watcher_reloads_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        let mut watcher = Watcher::new(path.clone());
        assert_eq!(watcher.poll(), Some(Registry::default()));
        assert_eq!(watcher.poll(), None);
        std::fs::write(&path, REGISTRY).unwrap();
        assert_eq!(watcher.poll().unwrap().projects.len(), 4);
        assert_eq!(watcher.poll(), None);
        // Replaced atomically, as the bar writes it.
        let next = dir.path().join("next.json");
        std::fs::write(
            &next,
            r#"{"version":1,"projects":[{"slug":"a","name":"A"}]}"#,
        )
        .unwrap();
        std::fs::rename(&next, &path).unwrap();
        assert_eq!(watcher.poll().unwrap().projects.len(), 1);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(watcher.poll(), Some(Registry::default()));
    }
}
