//! Read-only discovery of Skills installed outside this toolbox.
use crate::models::{Record, Skill};
use std::{fs, io::Read, path::Path};

pub fn manifest_name(markdown: &str) -> Option<String> {
    if markdown.len() > 262_144 {
        return None;
    }
    let mut lines = markdown.trim_start_matches('\u{feff}').lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut header = String::new();
    for line in lines {
        if line.trim() == "---" {
            let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(&header).ok()?;
            return value
                .get("name")?
                .as_str()
                .map(str::trim)
                .filter(|name| {
                    !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
                })
                .map(str::to_owned);
        }
        header.push_str(line);
        header.push('\n');
    }
    None
}

pub fn path_key(path: &Path) -> String {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

pub fn matches(record: &Record, skill: &Skill) -> bool {
    let folder = Path::new(&record.path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let same = |name: &str| {
        name.eq_ignore_ascii_case(&record.skill_id) || name.eq_ignore_ascii_case(folder)
    };
    same(&skill.id) || manifest_name(&skill.markdown).is_some_and(|name| same(&name))
}

/// A Skill may be a flat Markdown file at the source root, a directory with
/// `SKILL.md`, or a `SKILL.md` nested in grouping directories. OpenCode stops
/// searching six directories below the source root.
const MAX_SKILL_DEPTH: usize = 6;

pub fn exists(path: &Path) -> bool {
    if path.is_dir() {
        path.join("SKILL.md").is_file()
    } else {
        path.is_file() && is_markdown(path)
    }
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("md"))
}

/// True when a path below `root` is hidden or belongs to a dependency tree.
/// The root itself may contain dot-prefixed directories such as `.opencode`.
pub fn excluded_below(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).ok().is_some_and(|relative| {
        relative.components().any(|component| {
            component.as_os_str().to_str().is_some_and(|name| {
                name.starts_with('.') || name.eq_ignore_ascii_case("node_modules")
            })
        })
    })
}

pub fn scan(root: &Path, target: &str, scope: &str) -> Vec<Record> {
    let Ok(entries) = fs::read_dir(root) else {
        return vec![];
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        collect(&entry.path(), 0, target, scope, &mut records);
    }
    records.sort_by(|a, b| a.path.cmp(&b.path));
    records
}

fn collect(path: &Path, depth: usize, target: &str, scope: &str, records: &mut Vec<Record>) {
    let folder = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if folder.starts_with('.') || folder.eq_ignore_ascii_case("node_modules") {
        return;
    }
    if path.is_dir() {
        let skill_file = path.join("SKILL.md");
        if skill_file.is_file() {
            push(path, &skill_file, folder, target, scope, records);
            // A directory containing SKILL.md is one Skill. OpenCode does not
            // search inside it for more Skills.
            return;
        }
        if depth >= MAX_SKILL_DEPTH {
            return;
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                collect(&entry.path(), depth + 1, target, scope, records);
            }
        }
    } else if depth == 0 && is_markdown(path) {
        // Flat Markdown Skills are only recognized at the source root.
        push(path, path, folder, target, scope, records);
    }
}

fn push(
    path: &Path,
    markdown: &Path,
    fallback: &str,
    target: &str,
    scope: &str,
    records: &mut Vec<Record>,
) {
    let mut bytes = Vec::new();
    if let Ok(file) = fs::File::open(markdown) {
        let _ = file.take(262_145).read_to_end(&mut bytes);
    }
    let fallback = if markdown == path {
        path.file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or(fallback)
    } else {
        fallback
    };
    let name = std::str::from_utf8(&bytes)
        .ok()
        .and_then(manifest_name)
        .unwrap_or_else(|| fallback.to_owned());
    records.push(Record {
        id: format!("local-{}", crate::service::hash(path_key(path).as_bytes())),
        skill_id: name.clone(),
        title: name,
        version: String::new(),
        revision: String::new(),
        target: target.into(),
        scope: scope.into(),
        path: path.to_string_lossy().into_owned(),
        installed_at: 0,
        runtimes: vec![],
        package_sha256: String::new(),
        configuration: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, name: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("---\nname: {name}\n---\n")).unwrap();
    }

    #[test]
    fn scan_reads_flat_grouped_and_direct_skills_without_entering_skill_dirs() {
        let root =
            std::env::temp_dir().join(format!("cyapi-installed-scan-{}", uuid::Uuid::new_v4()));
        write(&root.join("flat.md"), "flat");
        write(&root.join("direct/SKILL.md"), "direct");
        write(&root.join("teams/release/SKILL.md"), "release");
        // A directory inside an existing Skill is not another Skill.
        write(&root.join("direct/children/SKILL.md"), "nested");
        fs::create_dir_all(root.join("empty/node_modules")).unwrap();
        fs::write(root.join("empty/node_modules/SKILL.md"), "ignored").unwrap();

        let records = scan(&root, "opencode", "global");
        let mut ids: Vec<_> = records
            .iter()
            .map(|record| record.skill_id.as_str())
            .collect();
        ids.sort();
        assert_eq!(ids, vec!["direct", "flat", "release"]);
        assert!(records
            .iter()
            .any(|record| Path::new(&record.path) == root.join("flat.md")));
        assert!(exists(&root.join("flat.md")));
        assert!(exists(&root.join("teams/release")));
        fs::remove_dir_all(root).unwrap();
    }
}
