//! Loads the Hachimi-localized skill-name catalogue from text_data_dict.json.
//! Category 47 contains skill names; category 147 has a second skill-name range.
use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static NAMES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static STATUS: OnceLock<Mutex<String>> = OnceLock::new();

fn names_lock() -> &'static Mutex<Vec<String>> {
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
    let root = ROOT.get().ok_or_else(|| "Hachimi base directory is unavailable.".to_string())?;
    let candidates = [
        root.join("localized_data").join("text_data_dict.json"),
        root.join("hachimi").join("localized_data").join("text_data_dict.json"),
        root.join("translation").join("localized_data").join("text_data_dict.json"),
    ];
    let path = candidates.iter().find(|p| p.is_file())
        .ok_or_else(|| "text_data_dict.json was not found in Hachimi localized_data. Using factors seen in-game instead.".to_string())?;
    let source = fs::read_to_string(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let data: serde_json::Value = serde_json::from_str(&source)
        .map_err(|e| format!("Could not parse Hachimi skill catalogue: {e}"))?;

    let mut names = BTreeSet::new();
    if let Some(entries) = data.get("47").and_then(|v| v.as_object()) {
        for value in entries.values().filter_map(|v| v.as_str()) {
            let name = value.trim();
            if !name.is_empty() { names.insert(name.to_string()); }
        }
    }
    if let Some(entries) = data.get("147").and_then(|v| v.as_object()) {
        for (id, value) in entries {
            let in_skill_range = id.parse::<u32>().map_or(false, |n| (2_000_100..=3_000_100).contains(&n));
            if !in_skill_range { continue; }
            if let Some(value) = value.as_str() {
                let name = value.trim();
                if !name.is_empty() { names.insert(name.to_string()); }
            }
        }
    }

    if names.is_empty() {
        return Err("No skill names were found in text_data_dict.json. Using factors seen in-game instead.".into());
    }
    let mut names: Vec<String> = names.into_iter().collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    let count = names.len();
    *names_lock().lock().unwrap_or_else(|e| e.into_inner()) = names;
    *status_lock().lock().unwrap_or_else(|e| e.into_inner()) =
        format!("Loaded {count} skill names from Hachimi translation data.");
    Ok(count)
}
