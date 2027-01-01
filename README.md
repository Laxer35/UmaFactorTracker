# Uma Factor Tracker

A Hachimi Edge Plugin API v3 project for Umamusume Pretty Derby JP.

## Current milestone: plugin bootstrap

This first version:
- Exports `hachimi_init_v3`.
- Resolves the documented Hachimi API v3 logging and GUI functions.
- Registers an **Uma Factor Tracker** item in Hachimi's menu.
- Builds an Android ARM64 shared library through GitHub Actions.

**Factor scanning is not implemented in this milestone.** The results and reroll screens need verified JP IL2CPP classes, fields, and method lifecycle details before attaching readers. This avoids inaccurate counts or unsafe hooks.

## Build

1. Open the **Actions** tab.
2. Select **Build Android ARM64**.
3. Choose **Run workflow**.
4. Download the `uma-factor-tracker-android-arm64` artifact after a successful run.

## Planned features

- In-menu target-factor editor.
- Normal and prioritised target categories.
- Green checkmarks for normal targets and orange checkmarks for prioritised targets.
- Named target-list save/load and auto-load.
- Total white genes and targeted white genes counters.
- Factor detection on both inheritance results and reroll selection screens.
- Separate tracking of selected state and target match state on reroll pages.

## Compatibility

- Umamusume JP client.
- Hachimi Plugin API v3.
- Android `aarch64` output: `libhachimi_uma_factor_tracker.so`.

The project follows the official Hachimi plugin development and API reference documentation. Optional API symbols must be checked at runtime because API v3 gained additional symbols in later Hachimi releases.
