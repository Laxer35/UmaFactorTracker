//! Skill-name catalogue.
//! The bundled names are extracted from UmaTL's Hachimi translation data:
//! https://github.com/UmaTL/hachimi-tl-en (localized_data/text_data_dict.json, category 47).
//! Local Hachimi data is merged when its text_data_dict contains category 47.
use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static NAMES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static STATUS: OnceLock<Mutex<String>> = OnceLock::new();

const BUNDLED_NAMES: &str = include_str!("../skill_names.json");

fn contains_japanese(value: &str) -> bool {\n    value.chars().any(|c| matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x9fff | 0xff66..=0xff9d))\n}\n\nfn names_lock() -> &'static Mutex<Vec<String>> {
    NAMES.get_or_init(|| Mutex::new(Vec::new()))
}
fn status_lock() -> &'static Mutex<String> {
    STATUS.get_or_init(|| Mutex::new("Skill catalogue has not been loaded.".into()))
}

pub fn init(root: PathBuf) {
    let _ = ROOT.set(root);
    let _ = reload();
}

pub fn status() -> String {
    status_lock().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn names() -> Vec<String> {
    names_lock().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn reload() -> Result<usize, String> {
    let mut names = BTreeSet::new();
    let mut local_count = 0usize;

    // Hachimi's local dictionary layout varies between translation sources.
    // Only consume category 47 when it actually contains string names.
    if let Some(root) = ROOT.get() {
        let candidates = [
            root.join("localized_data").join("text_data_dict.json"),
            root.join("hachimi").join("localized_data").join("text_data_dict.json"),
            root.join("translation").join("localized_data").join("text_data_dict.json"),
        ];
        for path in candidates.iter().filter(|p| p.is_file()) {
            if let Ok(source) = fs::read_to_string(path) {
                if let Ok(data) = serde_json::from_str::<serde_json::Value>(&source) {
                    if let Some(entries) = data.get("47").and_then(|v| v.as_object()) {
                        for value in entries.values().filter_map(|v| v.as_str()) {
                            let name = value.trim();
                            if !name.is_empty() && contains_japanese(name) && names.insert(name.to_string()) {
                                local_count += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    // The bundled list is the reliable fallback: category 47 in UmaTL's
    // published Hachimi text_data_dict is the game's skill-name table.
    let bundled: Vec<String> = serde_json::from_str(BUNDLED_NAMES)
        .map_err(|e| format!("Bundled skill catalogue could not be parsed: {e}"))?;
    for name in bundled {
        let name = name.trim();
        if !name.is_empty() {
            names.insert(name.to_string());
        }
    }

    if names.is_empty() {
        return Err("No skill names are available from local or bundled data.".into());
    }

    let mut names: Vec<String> = names.into_iter().collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    let count = names.len();
    *names_lock().lock().unwrap_or_else(|e| e.into_inner()) = names;
    *status_lock().lock().unwrap_or_else(|e| e.into_inner()) = format!(
        "Loaded {count} Japanese skill names from bundled catalogue{}.",
        if local_count > 0 { format!(" and {local_count} local Hachimi entries") } else { String::new() }
    );
    Ok(count)
}
