//! Browser font override manager:
//! 1. Auto-detects Firefox, Zen, Floorp, and LibreWolf profiles and writes a reversible
//!    managed block in `user.js` setting `font.name.*` and `browser.display.use_document_fonts = 0`
//!    (native Gecko override, zero extensions).
//! 2. Generates a minimal 2-file Zero-JS Manifest V3 Chromium extension (`manifest.json` +
//!    `override.css` injected at `document_start`) with `:not()` selectors protecting icon fonts
//!    (`fa-`, `icon`, `material-icons`, `material-symbols-*`). Never mutates Chromium `Preferences` JSON.

use crate::config::BrowsersConfig;
use std::fs;
use std::path::{Path, PathBuf};

const MARKER_START: &str = "// >>> WIN_TWEAKER FONT OVERRIDE START (managed — do not edit) <<<";
const MARKER_END: &str = "// >>> WIN_TWEAKER FONT OVERRIDE END <<<";

/// Known Gecko-based browser profile root directories under `%APPDATA%`.
const GECKO_BROWSERS: &[(&str, &str)] = &[
    ("Firefox", r"Mozilla\Firefox"),
    ("Zen", r"zen"),
    ("Floorp", r"Floorp"),
    ("LibreWolf", r"librewolf"),
];

#[derive(Debug, Clone)]
pub struct GeckoProfile {
    pub browser: &'static str,
    pub path: PathBuf,
}

/// Discovers existing profile directories for Firefox, Zen, Floorp, and LibreWolf.
pub fn discover_gecko_profiles() -> Vec<GeckoProfile> {
    let mut found = Vec::new();
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return found;
    };
    let base = PathBuf::from(appdata);

    for &(browser_name, rel_dir) in GECKO_BROWSERS {
        let root = base.join(rel_dir);
        if !root.exists() {
            continue;
        }

        // 1. Parse `profiles.ini` if present (handles custom/non-standard profile locations)
        let ini_path = root.join("profiles.ini");
        if let Ok(content) = fs::read_to_string(&ini_path) {
            let mut is_relative = true;
            let mut rel_or_abs: Option<String> = None;

            for line in content.lines().chain(std::iter::once("[EOF]")) {
                let trimmed = line.trim();
                if trimmed.starts_with('[') {
                    if let Some(p_str) = rel_or_abs.take() {
                        let candidate = if is_relative {
                            root.join(&p_str)
                        } else {
                            PathBuf::from(&p_str)
                        };
                        if candidate.is_dir() && !found.iter().any(|g: &GeckoProfile| g.path == candidate) {
                            found.push(GeckoProfile {
                                browser: browser_name,
                                path: candidate,
                            });
                        }
                    }
                    is_relative = true;
                } else if let Some((k, v)) = trimmed.split_once('=') {
                    match k.trim() {
                        "IsRelative" => is_relative = v.trim() != "0",
                        "Path" => rel_or_abs = Some(v.trim().to_string()),
                        _ => {}
                    }
                }
            }
        }

        // 2. Also scan `<root>\Profiles\*` directly as a fallback
        let profiles_dir = root.join("Profiles");
        if let Ok(entries) = fs::read_dir(&profiles_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() && !found.iter().any(|g| g.path == p) {
                    found.push(GeckoProfile {
                        browser: browser_name,
                        path: p,
                    });
                }
            }
        }
    }

    found
}

fn escape_js_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Renders the managed `user.js` block for Gecko browsers.
pub fn render_gecko_user_js_block(font_family: &str, monospace: Option<&str>) -> String {
    let font = escape_js_string(font_family);
    let mono = escape_js_string(monospace.unwrap_or(font_family));

    format!(
        "{start}\n\
         user_pref(\"browser.display.use_document_fonts\", 0);\n\
         user_pref(\"font.default.x-western\", \"sans-serif\");\n\
         user_pref(\"font.name.sans-serif.x-western\", \"{font}\");\n\
         user_pref(\"font.name.serif.x-western\", \"{font}\");\n\
         user_pref(\"font.name.monospace.x-western\", \"{mono}\");\n\
         user_pref(\"font.name.sans-serif.x-unicode\", \"{font}\");\n\
         user_pref(\"font.name.serif.x-unicode\", \"{font}\");\n\
         user_pref(\"font.name.monospace.x-unicode\", \"{mono}\");\n\
         {end}\n",
        start = MARKER_START,
        end = MARKER_END,
        font = font,
        mono = mono,
    )
}

/// Strips any existing `win_tweaker` managed block from `user.js` text while preserving
/// all user-authored preferences outside the markers.
pub fn strip_managed_block(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut inside = false;
    for line in content.lines() {
        if line.trim() == MARKER_START {
            inside = true;
            continue;
        }
        if line.trim() == MARKER_END {
            inside = false;
            continue;
        }
        if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Writes or updates the managed block in `<profile>/user.js` non-destructively.
pub fn patch_gecko_user_js(
    profile_dir: &Path,
    font_family: &str,
    monospace: Option<&str>,
) -> Result<(), String> {
    let user_js = profile_dir.join("user.js");
    let existing = if user_js.exists() {
        fs::read_to_string(&user_js)
            .map_err(|e| format!("Failed to read '{}': {}", user_js.display(), e))?
    } else {
        String::new()
    };

    let cleaned = strip_managed_block(&existing);
    let block = render_gecko_user_js_block(font_family, monospace);
    let mut final_content = cleaned;
    if !final_content.is_empty() && !final_content.ends_with('\n') {
        final_content.push('\n');
    }
    final_content.push_str(&block);

    fs::write(&user_js, final_content)
        .map_err(|e| format!("Failed to write '{}': {}", user_js.display(), e))
}

/// Removes the managed block from `<profile>/user.js` (deletes `user.js` if it becomes empty).
pub fn restore_gecko_user_js(profile_dir: &Path) -> Result<bool, String> {
    let user_js = profile_dir.join("user.js");
    if !user_js.exists() {
        return Ok(false);
    }
    let existing = fs::read_to_string(&user_js)
        .map_err(|e| format!("Failed to read '{}': {}", user_js.display(), e))?;
    if !existing.contains(MARKER_START) {
        return Ok(false);
    }
    let cleaned = strip_managed_block(&existing);
    if cleaned.trim().is_empty() {
        fs::remove_file(&user_js)
            .map_err(|e| format!("Failed to remove empty '{}': {}", user_js.display(), e))?;
    } else {
        fs::write(&user_js, cleaned)
            .map_err(|e| format!("Failed to restore '{}': {}", user_js.display(), e))?;
    }
    Ok(true)
}

/// Generates a minimal 2-file Zero-JS Manifest V3 Chromium extension (`manifest.json` +
/// `override.css` injected at `document_start`) with `:not()` icon-font protection.
pub fn generate_chromium_mv3_extension(out_dir: &Path, font_family: &str) -> Result<(), String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("Failed to create '{}': {}", out_dir.display(), e))?;

    let manifest_json = r#"{
  "manifest_version": 3,
  "name": "win_tweaker Font Override (Zero-JS)",
  "version": "1.0.0",
  "description": "Zero-overhead CSS-only system font override with icon-font protection.",
  "content_scripts": [
    {
      "matches": ["<all_urls>"],
      "css": ["override.css"],
      "run_at": "document_start",
      "all_frames": true
    }
  ]
}
"#;

    let safe_font = font_family.replace('"', "");
    let override_css = format!(
        r#"/* Generated by win_tweaker — Zero-JS Manifest V3 font override (document_start) */
/* Protects FontAwesome, Material Icons, Material Symbols, and generic icon classes */
*:not([class*="fa-"]):not([class*="icon"]):not([class*="material-icons"]):not([class*="material-symbols-"]):not([class*="codicon"]):not([class*="glyphicon"]):not(i):not(pre):not(code):not(kbd):not(samp) {{
  font-family: "{font}", system-ui, -apple-system, sans-serif !important;
}}
"#,
        font = safe_font
    );

    fs::write(out_dir.join("manifest.json"), manifest_json)
        .map_err(|e| format!("Failed to write manifest.json: {}", e))?;
    fs::write(out_dir.join("override.css"), override_css)
        .map_err(|e| format!("Failed to write override.css: {}", e))?;
    Ok(())
}

pub fn apply_browsers(cfg: &BrowsersConfig, dry_run: bool) -> Result<(), String> {
    if !cfg.enabled {
        return Ok(());
    }

    if cfg.patch_gecko_browsers {
        let profiles = discover_gecko_profiles();
        if profiles.is_empty() {
            println!("  [browsers] No Firefox/Zen/Floorp/LibreWolf profiles detected.");
        } else {
            for prof in &profiles {
                if dry_run {
                    println!(
                        "  [dry-run] Would write user.js for {} profile: {}",
                        prof.browser,
                        prof.path.display()
                    );
                } else {
                    patch_gecko_user_js(
                        &prof.path,
                        &cfg.font_family,
                        cfg.monospace_family.as_deref(),
                    )?;
                    println!(
                        "  [browser] Patched {} user.js -> {}",
                        prof.browser,
                        prof.path.join("user.js").display()
                    );
                }
            }
        }
    }

    if cfg.generate_chromium_extension {
        let out_dir = Path::new(&cfg.chromium_extension_dir);
        if dry_run {
            println!(
                "  [dry-run] Would generate Zero-JS Chromium MV3 extension in '{}'",
                out_dir.display()
            );
        } else {
            generate_chromium_mv3_extension(out_dir, &cfg.font_family)?;
            println!(
                "  [browser] Generated Zero-JS Chromium MV3 extension -> {} (load unpacked in chrome://extensions)",
                out_dir.display()
            );
        }
    }

    Ok(())
}

pub fn restore_browsers(chromium_ext_dir: Option<&str>) -> Result<usize, String> {
    let mut restored = 0usize;
    for prof in discover_gecko_profiles() {
        if restore_gecko_user_js(&prof.path)? {
            println!(
                "  [restore] Cleaned win_tweaker block from {} user.js ({})",
                prof.browser,
                prof.path.display()
            );
            restored += 1;
        }
    }
    if let Some(dir_str) = chromium_ext_dir {
        let dir = Path::new(dir_str);
        if dir.exists() && dir.join("manifest.json").exists() && dir.join("override.css").exists() {
            fs::remove_dir_all(dir)
                .map_err(|e| format!("Failed to remove '{}': {}", dir.display(), e))?;
            println!(
                "  [restore] Removed generated Chromium extension directory '{}'",
                dir.display()
            );
            restored += 1;
        }
    }
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_user_js_block_is_fully_reversible() {
        let existing = "user_pref(\"toolkit.telemetry.enabled\", false);\n";
        let block = render_gecko_user_js_block("Inter", Some("JetBrains Mono"));
        let combined = format!("{}{}", existing, block);
        assert!(combined.contains("browser.display.use_document_fonts"));
        assert!(combined.contains("Inter"));

        let stripped = strip_managed_block(&combined);
        assert_eq!(stripped, existing);
    }
}
