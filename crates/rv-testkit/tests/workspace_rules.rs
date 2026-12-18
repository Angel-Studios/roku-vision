//! Integration tests that check the workspace layout and crate rules.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const PLANNED_CRATES: [&str; 10] = [
    "rce-client",
    "rce-media",
    "roku-vision",
    "roku-vision-window",
    "rv-api",
    "rv-decode",
    "rv-engine",
    "rv-gui",
    "rv-mcp",
    "rv-testkit",
];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("rv-testkit sits two folders below the workspace root")
        .to_path_buf()
}

fn read_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| {
        panic!("cannot read {}: {err}", path.display());
    })
}

fn crate_root_source(root: &Path, name: &str) -> PathBuf {
    let file = if name == "roku-vision" || name == "roku-vision-window" {
        "main.rs"
    } else {
        "lib.rs"
    };
    root.join("crates").join(name).join("src").join(file)
}

#[test]
fn each_planned_crate_exists() {
    let crates_dir = workspace_root().join("crates");
    let entries = fs::read_dir(&crates_dir).unwrap_or_else(|err| {
        panic!("cannot read {}: {err}", crates_dir.display());
    });

    let mut actual = BTreeSet::new();
    for entry in entries {
        let entry = entry.unwrap_or_else(|err| {
            panic!("cannot read an entry in {}: {err}", crates_dir.display());
        });
        let path = entry.path();
        if path.is_dir() && path.join("Cargo.toml").is_file() {
            let name = entry
                .file_name()
                .into_string()
                .expect("crate folder name is valid UTF-8");
            actual.insert(name);
        }
    }

    let expected: BTreeSet<String> = PLANNED_CRATES.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        actual,
        expected,
        "rule: {} must hold only the ten planned crates",
        crates_dir.display()
    );
}

#[test]
fn each_crate_root_forbids_unsafe_code() {
    let root = workspace_root();
    for name in PLANNED_CRATES {
        if name == "rv-decode" {
            continue;
        }
        let path = crate_root_source(&root, name);
        let text = read_text(&path);
        assert!(
            text.lines().any(|line| line == "#![forbid(unsafe_code)]"),
            "rule: {} must contain the line `#![forbid(unsafe_code)]`",
            path.display()
        );
    }
}

#[test]
fn rv_decode_requires_safety_comments() {
    let path = crate_root_source(&workspace_root(), "rv-decode");
    let text = read_text(&path);
    for required in [
        "#![deny(unsafe_op_in_unsafe_fn)]",
        "#![deny(clippy::undocumented_unsafe_blocks)]",
    ] {
        assert!(
            text.lines().any(|line| line == required),
            "rule: {} must contain the line `{required}`",
            path.display()
        );
    }
}

#[test]
fn each_crate_uses_workspace_lints_and_license() {
    let root = workspace_root();
    for name in PLANNED_CRATES {
        let path = root.join("crates").join(name).join("Cargo.toml");
        let text = read_text(&path);
        let lines: Vec<&str> = text.lines().collect();

        assert!(
            lines.contains(&"license.workspace = true"),
            "rule: {} must contain the line `license.workspace = true`",
            path.display()
        );

        let has_workspace_lints = lines
            .windows(2)
            .any(|pair| pair[0] == "[lints]" && pair[1] == "workspace = true");
        assert!(
            has_workspace_lints,
            "rule: {} must contain `workspace = true` directly after `[lints]`",
            path.display()
        );
    }
}

/// Gives the lines of each `[section]` of a manifest, keyed by the section name.
fn manifest_sections(text: &str) -> Vec<(String, Vec<String>)> {
    let mut sections: Vec<(String, Vec<String>)> = vec![(String::new(), Vec::new())];
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let name = trimmed.trim_matches(|c| c == '[' || c == ']').to_owned();
            sections.push((name, Vec::new()));
        } else if let Some((_, lines)) = sections.last_mut() {
            lines.push(trimmed.to_owned());
        }
    }
    sections
}

/// Gives the dependency name of a manifest line, or `None` for a line with no dependency.
fn dependency_name(line: &str) -> Option<String> {
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    Some(key.split('.').next().unwrap_or(key).trim().to_owned())
}

#[test]
fn low_crates_have_no_workspace_dependency() {
    let root = workspace_root();
    for name in ["rce-client", "rce-media", "rv-decode"] {
        let path = root.join("crates").join(name).join("Cargo.toml");
        let text = read_text(&path);
        for (section, lines) in manifest_sections(&text) {
            let is_dev = section == "dev-dependencies" || section.ends_with(".dev-dependencies");
            let is_dependency_section = section.ends_with("dependencies");
            if !is_dependency_section {
                continue;
            }
            for line in &lines {
                let Some(dependency) = dependency_name(line) else {
                    continue;
                };
                let is_workspace_crate = PLANNED_CRATES.contains(&dependency.as_str());
                if is_dev {
                    // Layer rule 3 permits the test stand-ins as a dev-dependency only.
                    assert!(
                        !is_workspace_crate || dependency == "rv-testkit",
                        "rule: {} may use only `rv-testkit` as a workspace dev-dependency, not `{dependency}`",
                        path.display()
                    );
                } else {
                    assert!(
                        !is_workspace_crate && !line.contains("path ="),
                        "rule: {} section [{section}] must not contain the workspace dependency `{line}` (layer rule 3)",
                        path.display()
                    );
                }
            }
        }
    }
}
