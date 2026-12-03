use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_PATH: &str = "tweaks.toml";
pub const PROFILES_DIR: &str = "profiles";
pub const ACTIVE_PROFILE_FILE: &str = "profiles/.active";
pub const BACKUPS_DIR: &str = "backups";

/// Top-level declarative desired-state configuration (`tweaks.toml` or `profiles/<name>.toml`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub meta: ProfileMeta,
    #[serde(default)]
    pub tweaks: TweaksConfig,
    #[serde(default)]
    pub fonts: FontsConfig,
    #[serde(default)]
    pub browsers: BrowsersConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileMeta {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub target_hardware: String,
}

impl Default for ProfileMeta {
    fn default() -> Self {
        Self {
            name: "9800x3d-gaming".to_string(),
            description: "Proven zero-overhead Windows 11 gaming & latency profile".to_string(),
            target_hardware: "AMD Ryzen 7 9800X3D + NVIDIA RTX 4080 Super + 32GB RAM".to_string(),
        }
    }
}

/// Every tweak is individually toggleable:
/// - `Some(true)`  => Apply the optimized tweak state.
/// - `Some(false)` => Explicitly enforce Windows default / disable the tweak.
/// - `None` (omitted/commented in TOML) => Unmanaged; `apply` skips it and `status` marks it SKIPPED.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TweaksConfig {
    /// 14. Enforce Windows Balanced Power Plan (`381b4222-f694-41f0-9685-ff5bb260df2e`) via powrprof.dll.
    /// Applied first so ASPM and USB Selective Suspend write to the active Balanced plan.
    pub enforce_balanced_power_plan: Option<bool>,
    /// 1. Hardware-Accelerated GPU Scheduling (`HwSchMode = 2`).
    pub hardware_accelerated_gpu_scheduling: Option<bool>,
    /// 2. Disable VBS & Memory Integrity / HVCI (`EnableVirtualizationBasedSecurity = 0`, `HypervisorEnforcedCodeIntegrity\Enabled = 0`).
    pub disable_vbs_memory_integrity: Option<bool>,
    /// 3. Enable Windows Game Mode (`AutoGameModeEnabled = 1`).
    pub enable_game_mode: Option<bool>,
    /// 4. Optimizations for Windowed Games (`SwapEffectUpgradeEnable=1` in `DirectXUserGlobalSettings`).
    pub windowed_game_optimizations: Option<bool>,
    /// 5. Disable Game DVR & Background Recording (`GameDVR_Enabled = 0`, `AllowGameDVR = 0`).
    pub disable_game_dvr: Option<bool>,
    /// 6. Disable Multi-Plane Overlay / MPO (`OverlayTestMode = 5`).
    pub disable_mpo: Option<bool>,
    /// 7. Disable PCIe Link State Power Management / ASPM (AC index `0` via powrprof.dll).
    pub disable_pcie_aspm: Option<bool>,
    /// 8. Disable USB Selective Suspend (AC index `0` via powrprof.dll).
    pub disable_usb_selective_suspend: Option<bool>,
    /// 9. Disable Windows Power Throttling (`PowerThrottlingOff = 1`).
    pub disable_power_throttling: Option<bool>,
    /// 10. Enable Global Timer Resolution Requests (`GlobalTimerResolutionRequests = 1`).
    pub enable_global_timer_resolution: Option<bool>,
    /// 11. Disable Pointer Precision / Mouse Acceleration (`MouseSpeed/Threshold1/Threshold2 = "0"` + `SPI_SETMOUSE`).
    pub disable_mouse_acceleration: Option<bool>,
    /// 12. Disable Delivery Optimization P2P (`DODownloadMode = 0`).
    pub disable_delivery_optimization_p2p: Option<bool>,
    /// 13. Zero Menu Show Delay (`MenuShowDelay = "0"` + `SPI_SETMENUSHOWDELAY`).
    pub zero_menu_show_delay: Option<bool>,
}

impl Default for TweaksConfig {
    fn default() -> Self {
        Self::gaming_9800x3d()
    }
}

impl TweaksConfig {
    /// Default optimized preset for AMD Ryzen 7 9800X3D + RTX 4080 Super.
    pub fn gaming_9800x3d() -> Self {
        Self {
            enforce_balanced_power_plan: Some(true),
            hardware_accelerated_gpu_scheduling: Some(true),
            disable_vbs_memory_integrity: Some(true),
            enable_game_mode: Some(true),
            windowed_game_optimizations: Some(true),
            disable_game_dvr: Some(true),
            disable_mpo: Some(true),
            disable_pcie_aspm: Some(true),
            disable_usb_selective_suspend: Some(true),
            disable_power_throttling: Some(true),
            enable_global_timer_resolution: Some(true),
            disable_mouse_acceleration: Some(true),
            disable_delivery_optimization_p2p: Some(true),
            zero_menu_show_delay: Some(true),
        }
    }

    /// Stock Windows 11 defaults (all optional tweaks explicitly toggled off / reverted).
    pub fn stock_windows() -> Self {
        Self {
            enforce_balanced_power_plan: Some(true),
            hardware_accelerated_gpu_scheduling: Some(false),
            disable_vbs_memory_integrity: Some(false),
            enable_game_mode: Some(true),
            windowed_game_optimizations: Some(false),
            disable_game_dvr: Some(false),
            disable_mpo: Some(false),
            disable_pcie_aspm: Some(false),
            disable_usb_selective_suspend: Some(false),
            disable_power_throttling: Some(false),
            enable_global_timer_resolution: Some(false),
            disable_mouse_acceleration: Some(false),
            disable_delivery_optimization_p2p: Some(false),
            zero_menu_show_delay: Some(false),
        }
    }

    /// Security-preserving preset (keeps VBS/HVCI enabled, applies safe GPU/power/latency tweaks).
    pub fn security_safe() -> Self {
        Self {
            disable_vbs_memory_integrity: Some(false),
            ..Self::gaming_9800x3d()
        }
    }

    pub fn get_toggle(&self, id: &str) -> Option<bool> {
        match id {
            "enforce_balanced_power_plan" => self.enforce_balanced_power_plan,
            "hardware_accelerated_gpu_scheduling" => self.hardware_accelerated_gpu_scheduling,
            "disable_vbs_memory_integrity" => self.disable_vbs_memory_integrity,
            "enable_game_mode" => self.enable_game_mode,
            "windowed_game_optimizations" => self.windowed_game_optimizations,
            "disable_game_dvr" => self.disable_game_dvr,
            "disable_mpo" => self.disable_mpo,
            "disable_pcie_aspm" => self.disable_pcie_aspm,
            "disable_usb_selective_suspend" => self.disable_usb_selective_suspend,
            "disable_power_throttling" => self.disable_power_throttling,
            "enable_global_timer_resolution" => self.enable_global_timer_resolution,
            "disable_mouse_acceleration" => self.disable_mouse_acceleration,
            "disable_delivery_optimization_p2p" => self.disable_delivery_optimization_p2p,
            "zero_menu_show_delay" => self.zero_menu_show_delay,
            _ => None,
        }
    }

    pub fn set_toggle(&mut self, id: &str, val: Option<bool>) {
        match id {
            "enforce_balanced_power_plan" => self.enforce_balanced_power_plan = val,
            "hardware_accelerated_gpu_scheduling" => self.hardware_accelerated_gpu_scheduling = val,
            "disable_vbs_memory_integrity" => self.disable_vbs_memory_integrity = val,
            "enable_game_mode" => self.enable_game_mode = val,
            "windowed_game_optimizations" => self.windowed_game_optimizations = val,
            "disable_game_dvr" => self.disable_game_dvr = val,
            "disable_mpo" => self.disable_mpo = val,
            "disable_pcie_aspm" => self.disable_pcie_aspm = val,
            "disable_usb_selective_suspend" => self.disable_usb_selective_suspend = val,
            "disable_power_throttling" => self.disable_power_throttling = val,
            "enable_global_timer_resolution" => self.enable_global_timer_resolution = val,
            "disable_mouse_acceleration" => self.disable_mouse_acceleration = val,
            "disable_delivery_optimization_p2p" => self.disable_delivery_optimization_p2p = val,
            "zero_menu_show_delay" => self.zero_menu_show_delay = val,
            _ => {}
        }
    }
}

/// System-wide SFNT font replacement configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontsConfig {
    /// Master toggle for system-wide font patching & registry replacement.
    pub enabled: bool,
    /// Display name of the custom font (e.g., "Inter", "IBM Plex Sans", "SF Pro Text").
    pub display_name: String,
    /// Source `.ttf` or `.otf` file paths for each Segoe UI / Segoe UI Variable style slot.
    /// Any omitted style automatically falls back to `regular`.
    pub regular: String,
    /// Optional Variable Font (`.ttf`) for Windows 11 `Segoe UI Variable` (`SegUIVar.ttf`) used by WinUI 3 / Explorer / Settings.
    #[serde(default)]
    pub variable: Option<String>,
    #[serde(default)]
    pub bold: Option<String>,
    #[serde(default)]
    pub italic: Option<String>,
    #[serde(default)]
    pub bold_italic: Option<String>,
    #[serde(default)]
    pub light: Option<String>,
    #[serde(default)]
    pub semilight: Option<String>,
    #[serde(default)]
    pub semibold: Option<String>,
    /// Optional legacy fallback families to redirect in `FontSubstitutes`
    /// (e.g., `["Arial", "Tahoma", "Verdana", "Times New Roman"]`).
    #[serde(default)]
    pub replace_fallbacks: Vec<String>,
}

impl Default for FontsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            display_name: "Inter".to_string(),
            regular: "fonts/Inter-Regular.ttf".to_string(),
            variable: Some("fonts/InterVariable.ttf".to_string()),
            bold: Some("fonts/Inter-Bold.ttf".to_string()),
            italic: Some("fonts/Inter-Italic.ttf".to_string()),
            bold_italic: Some("fonts/Inter-BoldItalic.ttf".to_string()),
            light: None,
            semilight: None,
            semibold: Some("fonts/Inter-SemiBold.ttf".to_string()),
            replace_fallbacks: vec![
                "Arial".to_string(),
                "Tahoma".to_string(),
                "Verdana".to_string(),
                "Times New Roman".to_string(),
            ],
        }
    }
}

/// Browser font override configuration (Gecko `user.js` + Zero-JS Chromium MV3 extension).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowsersConfig {
    /// Master toggle for browser overrides.
    pub enabled: bool,
    /// Font family name injected into Gecko `user.js` and Chromium `override.css`.
    pub font_family: String,
    /// Monospace font family for code blocks in Gecko `user.js` (optional).
    #[serde(default)]
    pub monospace_family: Option<String>,
    /// Auto-detect and write `user.js` for Firefox, Zen, Floorp, and LibreWolf.
    pub patch_gecko_browsers: bool,
    /// Generate a 2-file Zero-JS Manifest V3 Chromium extension (`manifest.json` + `override.css`).
    pub generate_chromium_extension: bool,
    /// Output directory for the generated Chromium extension.
    pub chromium_extension_dir: String,
}

impl Default for BrowsersConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            font_family: "Inter".to_string(),
            monospace_family: Some("JetBrains Mono".to_string()),
            patch_gecko_browsers: true,
            generate_chromium_extension: true,
            chromium_extension_dir: "chromium_font_override".to_string(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            meta: ProfileMeta::default(),
            tweaks: TweaksConfig::default(),
            fonts: FontsConfig::default(),
            browsers: BrowsersConfig::default(),
        }
    }
}

impl Config {
    pub fn from_preset(preset: &str, profile_name: &str) -> Result<Self, String> {
        let mut cfg = match preset {
            "9800x3d-gaming" | "gaming" | "default" => Self {
                meta: ProfileMeta {
                    name: profile_name.to_string(),
                    description: "Proven zero-overhead Windows 11 gaming & latency profile"
                        .to_string(),
                    target_hardware: "AMD Ryzen 7 9800X3D + NVIDIA RTX 4080 Super + 32GB RAM"
                        .to_string(),
                },
                tweaks: TweaksConfig::gaming_9800x3d(),
                fonts: FontsConfig::default(),
                browsers: BrowsersConfig::default(),
            },
            "stock" | "stock-windows" => Self {
                meta: ProfileMeta {
                    name: profile_name.to_string(),
                    description: "Windows 11 stock defaults (all optional tweaks disabled)"
                        .to_string(),
                    target_hardware: "Windows 11 Stock".to_string(),
                },
                tweaks: TweaksConfig::stock_windows(),
                fonts: FontsConfig::default(),
                browsers: BrowsersConfig::default(),
            },
            "security-safe" | "safe" => Self {
                meta: ProfileMeta {
                    name: profile_name.to_string(),
                    description:
                        "Gaming & latency tweaks while keeping VBS / Memory Integrity enabled"
                            .to_string(),
                    target_hardware: "AMD Ryzen 7 9800X3D + NVIDIA RTX 4080 Super + 32GB RAM"
                        .to_string(),
                },
                tweaks: TweaksConfig::security_safe(),
                fonts: FontsConfig::default(),
                browsers: BrowsersConfig::default(),
            },
            other => {
                let candidate = profile_path(other);
                if candidate.exists() {
                    let mut cloned = Self::load(&candidate)?;
                    cloned.meta.name = profile_name.to_string();
                    cloned
                } else {
                    return Err(format!(
                        "Unknown preset or profile '{}'. Built-in presets: 9800x3d-gaming, stock, security-safe",
                        other
                    ));
                }
            }
        };
        cfg.meta.name = profile_name.to_string();
        Ok(cfg)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read config '{}': {}", path.display(), e))?;
        toml::from_str(&content)
            .map_err(|e| format!("Failed to parse TOML '{}': {}", path.display(), e))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!("Failed to create directory '{}': {}", parent.display(), e)
                })?;
            }
        }
        let header = "# win_tweaker declarative desired-state configuration\n\
                      # Set any tweak to `true` (optimized), `false` (Windows default), or comment it out to leave unmanaged.\n\n";
        let body = toml::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config to TOML: {}", e))?;
        fs::write(path, format!("{}{}", header, body))
            .map_err(|e| format!("Failed to write config '{}': {}", path.display(), e))
    }
}

pub fn validate_profile_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("Profile name must be between 1 and 64 characters.".to_string());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(
            "Profile name may only contain ASCII letters, digits, hyphens (-), and underscores (_)."
                .to_string(),
        );
    }
    Ok(())
}

pub fn profile_path(name: &str) -> PathBuf {
    PathBuf::from(PROFILES_DIR).join(format!("{}.toml", name))
}

pub fn list_profiles() -> Result<Vec<String>, String> {
    let dir = Path::new(PROFILES_DIR);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read profiles directory '{}': {}", dir.display(), e))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("toml") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                names.push(stem.to_string());
            }
        }
    }
    names.sort();
    Ok(names)
}

pub fn get_active_profile() -> Option<String> {
    fs::read_to_string(ACTIVE_PROFILE_FILE)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn set_active_profile(name: &str) -> Result<(), String> {
    validate_profile_name(name)?;
    let path = profile_path(name);
    if !path.exists() {
        return Err(format!(
            "Profile '{}' does not exist at '{}'.",
            name,
            path.display()
        ));
    }
    fs::create_dir_all(PROFILES_DIR)
        .map_err(|e| format!("Failed to create '{}': {}", PROFILES_DIR, e))?;
    fs::write(ACTIVE_PROFILE_FILE, format!("{}\n", name))
        .map_err(|e| format!("Failed to write active profile marker: {}", e))?;
    let cfg = Config::load(&path)?;
    cfg.save(Path::new(DEFAULT_CONFIG_PATH))?;
    Ok(())
}

pub fn resolve_config_path(profile: Option<&str>, config: Option<&str>) -> Result<PathBuf, String> {
    if let Some(p) = profile {
        validate_profile_name(p)?;
        let path = profile_path(p);
        if !path.exists() {
            return Err(format!(
                "Profile '{}' not found at '{}'. Run `win_tweaker profile create {}` first.",
                p,
                path.display(),
                p
            ));
        }
        return Ok(path);
    }
    if let Some(c) = config {
        return Ok(PathBuf::from(c));
    }
    Ok(PathBuf::from(DEFAULT_CONFIG_PATH))
}
