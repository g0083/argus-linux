//! Linux system font enumeration via `fc-list` (fontconfig).

use argus_core::i18n::Locale;
use argus_view_logic::fonts::Family;
use std::collections::BTreeSet;

pub(crate) fn installed_families(_locale: Locale) -> Vec<Family> {
    let Ok(output) = std::process::Command::new("fc-list")
        .args([":", "family", "spacing"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut seen = BTreeSet::new();
    let mut families = Vec::new();
    for line in text.lines() {
        let (names_part, spacing_part) = line.split_once(':').unwrap_or((line, ""));
        let monospaced = spacing_part.contains("spacing=100") || spacing_part.contains("spacing=110");
        for raw in names_part.split(',') {
            let name = raw.trim();
            if name.is_empty() || !seen.insert(name.to_owned()) {
                continue;
            }
            families.push(Family {
                shown: name.to_owned(),
                name: name.to_owned(),
                monospaced,
                covers: true,
            });
        }
    }
    families
}

pub(crate) fn family_usable(_name: &str) -> Option<bool> {
    Some(true)
}
