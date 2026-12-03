//! System-wide Windows 11 font replacement & rollback manager.
//!
//! - Captures pristine `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts` and
//!   `FontSubstitutes` values ONCE to `backups/font_backup.toml` before any change.
//! - Uses `font_patcher::patch_sfnt_name_table` (zero-copy + incremental checksums) to patch
//!   custom `.ttf`/`.otf` fonts into both legacy `Segoe UI` and Windows 11 `Segoe UI Variable`
//!   (`SegUIVar.ttf`) identities without breaking Variable Font (`fvar`) axes.
//! - Handles Windows locked font files cleanly via versioned filenames (`<stem>_v<N>.<ext>`).
//! - Optionally maps legacy fallback families (`Arial`, `Tahoma`, `Verdana`, `Times New Roman`).
//! - Restores pristine mappings from `backups/font_backup.toml` (or built-in Windows 11 defaults
//!   if the backup file is missing).

use crate::config::FontsConfig;
use crate::font_patcher::FontIdentity;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const FONT_BACKUP_FILE: &str = "backups/font_backup.toml";

/// TOML-safe representation of an optional `FontSubstitutes` registry value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state")]
pub enum SubBackup {
    Absent,
    Present { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontBackup {
    /// Original values from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts`
    pub fonts_registry: BTreeMap<String, String>,
    /// Original values from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\FontSubstitutes`
    pub font_substitutes: BTreeMap<String, SubBackup>,
    /// Versioned patched files written into `C:\Windows\Fonts` (tracked for optional cleanup).
    #[serde(default)]
    pub installed_files: Vec<String>,
}

/// Canonical Windows 11 Segoe UI + Segoe UI Variable registry entries and default filenames.
pub const SEGOE_UI_DEFAULTS: &[(&str, &str)] = &[
    ("Segoe UI (TrueType)", "segoeui.ttf"),
    ("Segoe UI Bold (TrueType)", "segoeuib.ttf"),
    ("Segoe UI Italic (TrueType)", "segoeuii.ttf"),
    ("Segoe UI Bold Italic (TrueType)", "segoeuiz.ttf"),
    ("Segoe UI Light (TrueType)", "segoeuil.ttf"),
    ("Segoe UI Light Italic (TrueType)", "seguili.ttf"),
    ("Segoe UI Semilight (TrueType)", "segoeuisl.ttf"),
    ("Segoe UI Semilight Italic (TrueType)", "seguisli.ttf"),
    ("Segoe UI Semibold (TrueType)", "seguisb.ttf"),
    ("Segoe UI Semibold Italic (TrueType)", "seguisbi.ttf"),
    ("Segoe UI Black (TrueType)", "seguibl.ttf"),
    ("Segoe UI Black Italic (TrueType)", "seguibli.ttf"),
    ("Segoe UI Variable (TrueType)", "SegUIVar.ttf"),
];

#[allow(dead_code)]
struct StyleSlot<'a> {
    reg_name: &'static str,
    stem: &'static str,
    source_path: &'a str,
    identity: FontIdentity,
}

fn build_segoe_slots(cfg: &FontsConfig) -> Vec<StyleSlot<'_>> {
    let reg = cfg.regular.as_str();
    let var = cfg.variable.as_deref().unwrap_or(reg);
    let bold = cfg.bold.as_deref().unwrap_or(reg);
    let italic = cfg.italic.as_deref().unwrap_or(reg);
    let bold_italic = cfg.bold_italic.as_deref().unwrap_or(bold);
    let light = cfg.light.as_deref().unwrap_or(reg);
    let semilight = cfg.semilight.as_deref().unwrap_or(reg);
    let semibold = cfg.semibold.as_deref().unwrap_or(bold);

    vec![
        StyleSlot {
            reg_name: "Segoe UI (TrueType)",
            stem: "wt_segoeui",
            source_path: reg,
            identity: FontIdentity {
                family: "Segoe UI".into(),
                subfamily: "Regular".into(),
                full_name: "Segoe UI".into(),
                postscript_name: "SegoeUI".into(),
                typo_family: "Segoe UI".into(),
                typo_subfamily: "Regular".into(),
            },
        },
        StyleSlot {
            reg_name: "Segoe UI Variable (TrueType)",
            stem: "wt_seguivar",
            source_path: var,
            identity: FontIdentity {
                family: "Segoe UI Variable".into(),
                subfamily: "Regular".into(),
                full_name: "Segoe UI Variable".into(),
                postscript_name: "SegoeUIVariable".into(),
                typo_family: "Segoe UI Variable".into(),
                typo_subfamily: "Regular".into(),
            },
        },
        StyleSlot {
            reg_name: "Segoe UI Bold (TrueType)",
            stem: "wt_segoeuib",
            source_path: bold,
            identity: FontIdentity {
                family: "Segoe UI".into(),
                subfamily: "Bold".into(),
                full_name: "Segoe UI Bold".into(),
                postscript_name: "SegoeUI-Bold".into(),
                typo_family: "Segoe UI".into(),
                typo_subfamily: "Bold".into(),
            },
        },
        StyleSlot {
            reg_name: "Segoe UI Italic (TrueType)",
            stem: "wt_segoeuii",
            source_path: italic,
            identity: FontIdentity {
                family: "Segoe UI".into(),
                subfamily: "Italic".into(),
                full_name: "Segoe UI Italic".into(),
                postscript_name: "SegoeUI-Italic".into(),
                typo_family: "Segoe UI".into(),
                typo_subfamily: "Italic".into(),
            },
        },
        StyleSlot {
            reg_name: "Segoe UI Bold Italic (TrueType)",
            stem: "wt_segoeuiz",
            source_path: bold_italic,
            identity: FontIdentity {
                family: "Segoe UI".into(),
                subfamily: "Bold Italic".into(),
                full_name: "Segoe UI Bold Italic".into(),
                postscript_name: "SegoeUI-BoldItalic".into(),
                typo_family: "Segoe UI".into(),
                typo_subfamily: "Bold Italic".into(),
            },
        },
        StyleSlot {
            reg_name: "Segoe UI Light (TrueType)",
            stem: "wt_segoeuil",
            source_path: light,
            identity: FontIdentity {
                family: "Segoe UI Light".into(),
                subfamily: "Regular".into(),
                full_name: "Segoe UI Light".into(),
                postscript_name: "SegoeUI-Light".into(),
                typo_family: "Segoe UI".into(),
                typo_subfamily: "Light".into(),
            },
        },
        StyleSlot {
            reg_name: "Segoe UI Semilight (TrueType)",
            stem: "wt_segoeuisl",
            source_path: semilight,
            identity: FontIdentity {
                family: "Segoe UI Semilight".into(),
                subfamily: "Regular".into(),
                full_name: "Segoe UI Semilight".into(),
                postscript_name: "SegoeUI-Semilight".into(),
                typo_family: "Segoe UI".into(),
                typo_subfamily: "Semilight".into(),
            },
        },
        StyleSlot {
            reg_name: "Segoe UI Semibold (TrueType)",
            stem: "wt_seguisb",
            source_path: semibold,
            identity: FontIdentity {
                family: "Segoe UI Semibold".into(),
                subfamily: "Regular".into(),
                full_name: "Segoe UI Semibold".into(),
                postscript_name: "SegoeUI-Semibold".into(),
                typo_family: "Segoe UI".into(),
                typo_subfamily: "Semibold".into(),
            },
        },
    ]
}

/// Writes `bytes` into `fonts_dir` using versioned filenames (`<stem>_v<N>.<ext>`) whenever
/// an existing target file is locked by Windows DWM/GDI/DirectWrite.
pub fn write_versioned_font(
    fonts_dir: &Path,
    stem: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<String, String> {
    for version in 1..=99u32 {
        let filename = format!("{}_v{}.{}", stem, version, ext);
        let dest = fonts_dir.join(&filename);
        match fs::write(&dest, bytes) {
            Ok(()) => return Ok(filename),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied || dest.exists() => {
                continue;
            }
            Err(e) => {
                return Err(format!(
                    "Failed to write patched font '{}': {}",
                    dest.display(),
                    e
                ));
            }
        }
    }
    Err(format!(
        "Exhausted versioned filenames (v1..v99) for '{}' in '{}'. Reboot and retry.",
        stem,
        fonts_dir.display()
    ))
}

pub fn apply_fonts(cfg: &FontsConfig, dry_run: bool) -> Result<usize, String> {
    if !cfg.enabled {
        return Ok(0);
    }

    let slots = build_segoe_slots(cfg);
    for slot in &slots {
        if !Path::new(slot.source_path).exists() {
            return Err(format!(
                "Configured font file for '{}' not found: '{}'",
                slot.reg_name, slot.source_path
            ));
        }
    }

    if dry_run {
        println!(
            "  [dry-run] Would patch {} Segoe UI / Segoe UI Variable styles using '{}' and update FontSubstitutes ({:?})",
            slots.len(),
            cfg.display_name,
            cfg.replace_fallbacks
        );
        return Ok(slots.len());
    }

    #[cfg(windows)]
    {
        use crate::font_patcher::patch_sfnt_name_table;
        use std::path::PathBuf;

        let created_backup = platform::ensure_font_backup(&cfg.replace_fallbacks)?;
        if created_backup {
            println!(
                "[backup] Captured pristine font registry keys -> {}",
                FONT_BACKUP_FILE
            );
        }

        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
        let fonts_dir = PathBuf::from(&windir).join("Fonts");

        let mut installed_files = Vec::new();
        for slot in &slots {
            let src_path = Path::new(slot.source_path);
            let ext = src_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("ttf");
            let raw_bytes = fs::read(src_path).map_err(|e| {
                format!("Failed to read source font '{}': {}", src_path.display(), e)
            })?;
            let patched = patch_sfnt_name_table(&raw_bytes, &slot.identity)?;
            let installed_name = write_versioned_font(&fonts_dir, slot.stem, ext, &patched)?;
            platform::set_font_registry_value(slot.reg_name, &installed_name)?;
            println!("  [font] {} -> {}", slot.reg_name, installed_name);
            installed_files.push(installed_name);
        }

        platform::set_font_substitute("Segoe UI", "Segoe UI")?;
        platform::set_font_substitute("Segoe UI Variable", "Segoe UI Variable")?;
        for fallback in &cfg.replace_fallbacks {
            platform::set_font_substitute(fallback, "Segoe UI")?;
            println!("  [font-fallback] {} -> Segoe UI", fallback);
        }

        platform::record_installed_files(&installed_files)?;
        Ok(slots.len())
    }

    #[cfg(not(windows))]
    {
        Err("System-wide font installation is only supported on Windows 11.".to_string())
    }
}

pub fn restore_fonts() -> Result<(), String> {
    let backup_path = Path::new(FONT_BACKUP_FILE);
    let backup = if backup_path.exists() {
        let content = fs::read_to_string(backup_path)
            .map_err(|e| format!("Failed to read '{}': {}", backup_path.display(), e))?;
        toml::from_str::<FontBackup>(&content)
            .map_err(|e| format!("Failed to parse '{}': {}", backup_path.display(), e))?
    } else {
        println!(
            "[restore] '{}' not found; falling back to built-in Windows 11 Segoe UI defaults.",
            FONT_BACKUP_FILE
        );
        default_windows11_font_backup()
    };

    #[cfg(windows)]
    {
        platform::restore_font_backup(&backup)?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = backup;
        Err("System-wide font restore is only supported on Windows 11.".to_string())
    }
}

pub fn default_windows11_font_backup() -> FontBackup {
    let mut fonts_registry = BTreeMap::new();
    for &(name, file) in SEGOE_UI_DEFAULTS {
        fonts_registry.insert(name.to_string(), file.to_string());
    }
    let mut font_substitutes = BTreeMap::new();
    for family in [
        "Segoe UI",
        "Segoe UI Variable",
        "Arial",
        "Tahoma",
        "Verdana",
        "Times New Roman",
    ] {
        font_substitutes.insert(family.to_string(), SubBackup::Absent);
    }
    FontBackup {
        fonts_registry,
        font_substitutes,
        installed_files: Vec::new(),
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use crate::config::BACKUPS_DIR;
    use std::io::ErrorKind;
    use std::path::PathBuf;
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE};

    const KEY_FONTS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
    const KEY_FONT_SUBSTITUTES: &str =
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\FontSubstitutes";

    pub fn ensure_font_backup(fallbacks: &[String]) -> Result<bool, String> {
        let path = Path::new(FONT_BACKUP_FILE);
        if path.exists() {
            return Ok(false);
        }
        fs::create_dir_all(BACKUPS_DIR)
            .map_err(|e| format!("Failed to create '{}': {}", BACKUPS_DIR, e))?;

        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let fonts_key = hklm
            .open_subkey_with_flags(KEY_FONTS, KEY_READ)
            .map_err(|e| format!("Failed to read HKLM\\{}: {}", KEY_FONTS, e))?;
        let subs_key = hklm
            .open_subkey_with_flags(KEY_FONT_SUBSTITUTES, KEY_READ)
            .map_err(|e| format!("Failed to read HKLM\\{}: {}", KEY_FONT_SUBSTITUTES, e))?;

        let mut fonts_registry = BTreeMap::new();
        for &(reg_name, default_file) in SEGOE_UI_DEFAULTS {
            let val = fonts_key
                .get_value::<String, _>(reg_name)
                .unwrap_or_else(|_| default_file.to_string());
            fonts_registry.insert(reg_name.to_string(), val);
        }

        let mut font_substitutes = BTreeMap::new();
        let mut sub_names: Vec<String> = vec![
            "Segoe UI".into(),
            "Segoe UI Variable".into(),
            "Arial".into(),
            "Tahoma".into(),
            "Verdana".into(),
            "Times New Roman".into(),
        ];
        for fb in fallbacks {
            if !sub_names.iter().any(|x| x.eq_ignore_ascii_case(fb)) {
                sub_names.push(fb.clone());
            }
        }
        for name in sub_names {
            let entry = match subs_key.get_value::<String, _>(&name) {
                Ok(v) => SubBackup::Present { value: v },
                Err(_) => SubBackup::Absent,
            };
            font_substitutes.insert(name, entry);
        }

        let backup = FontBackup {
            fonts_registry,
            font_substitutes,
            installed_files: Vec::new(),
        };
        let body = toml::to_string_pretty(&backup)
            .map_err(|e| format!("Failed to serialize font backup: {}", e))?;
        fs::write(path, body)
            .map_err(|e| format!("Failed to write '{}': {}", path.display(), e))?;
        Ok(true)
    }

    pub fn record_installed_files(files: &[String]) -> Result<(), String> {
        let path = Path::new(FONT_BACKUP_FILE);
        if !path.exists() {
            return Ok(());
        }
        let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut backup: FontBackup = toml::from_str(&content).map_err(|e| e.to_string())?;
        for f in files {
            if !backup.installed_files.contains(f) {
                backup.installed_files.push(f.clone());
            }
        }
        let body = toml::to_string_pretty(&backup).map_err(|e| e.to_string())?;
        fs::write(path, body).map_err(|e| e.to_string())
    }

    pub fn set_font_registry_value(name: &str, filename: &str) -> Result<(), String> {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let key = hklm
            .open_subkey_with_flags(KEY_FONTS, KEY_WRITE)
            .map_err(|e| format!("Failed to open HKLM\\{} for write: {}", KEY_FONTS, e))?;
        key.set_value(name, &filename)
            .map_err(|e| format!("Failed to set font value '{}': {}", name, e))
    }

    pub fn set_font_substitute(family: &str, target: &str) -> Result<(), String> {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let key = hklm
            .open_subkey_with_flags(KEY_FONT_SUBSTITUTES, KEY_WRITE)
            .map_err(|e| {
                format!(
                    "Failed to open HKLM\\{} for write: {}",
                    KEY_FONT_SUBSTITUTES, e
                )
            })?;
        key.set_value(family, &target)
            .map_err(|e| format!("Failed to set FontSubstitutes '{}': {}", family, e))
    }

    pub fn restore_font_backup(backup: &FontBackup) -> Result<(), String> {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let fonts_key = hklm
            .open_subkey_with_flags(KEY_FONTS, KEY_WRITE)
            .map_err(|e| format!("Failed to open HKLM\\{} for write: {}", KEY_FONTS, e))?;
        let subs_key = hklm
            .open_subkey_with_flags(KEY_FONT_SUBSTITUTES, KEY_WRITE)
            .map_err(|e| {
                format!(
                    "Failed to open HKLM\\{} for write: {}",
                    KEY_FONT_SUBSTITUTES, e
                )
            })?;

        for (name, orig_file) in &backup.fonts_registry {
            fonts_key
                .set_value(name, orig_file)
                .map_err(|e| format!("Failed to restore font '{}': {}", name, e))?;
        }

        for (family, orig_val) in &backup.font_substitutes {
            match orig_val {
                SubBackup::Present { value } => {
                    subs_key
                        .set_value(family, value)
                        .map_err(|e| format!("Failed to restore substitute '{}': {}", family, e))?;
                }
                SubBackup::Absent => match subs_key.delete_value(family) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(format!(
                            "Failed to delete substitute '{}': {}",
                            family, e
                        ));
                    }
                },
            }
        }

        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
        let fonts_dir = PathBuf::from(&windir).join("Fonts");
        for file in &backup.installed_files {
            let p = fonts_dir.join(file);
            if p.exists() {
                let _ = fs::remove_file(&p);
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_backup_roundtrips_cleanly_through_toml() {
        let mut backup = default_windows11_font_backup();
        backup.font_substitutes.insert(
            "MS Shell Dlg 2".to_string(),
            SubBackup::Present {
                value: "Tahoma".to_string(),
            },
        );
        backup.installed_files.push("wt_seguivar_v1.ttf".to_string());

        let serialized = toml::to_string_pretty(&backup).expect("TOML serialize font backup");
        let parsed: FontBackup =
            toml::from_str(&serialized).expect("TOML deserialize font backup");
        assert_eq!(backup, parsed);
    }
}
