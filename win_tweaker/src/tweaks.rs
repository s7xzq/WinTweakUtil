//! Data-driven Windows 11 tweaking engine using direct Registry (`winreg`),
//! `powrprof.dll` FFI, and `user32.dll` (`SystemParametersInfoW`) via `windows-sys`.
//! Zero `powercfg.exe` process spawning.
//!
//! Single-source-of-truth `CATALOG: &[TweakSpec]` drives status checks, apply,
//! pre-change TOML snapshot capture (`backups/prechange_state.toml`), and exact rollback.

use crate::config::{BACKUPS_DIR, TweaksConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const PRECHANGE_SNAPSHOT_FILE: &str = "backups/prechange_state.toml";

/// Raw 16-byte GUID representation usable in `const` catalog definitions on all platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawGuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

// Windows Balanced Power Plan: 381b4222-f694-41f0-9685-ff5bb260df2e
pub const GUID_BALANCED_PLAN: RawGuid = RawGuid {
    data1: 0x381b_4222,
    data2: 0xf694,
    data3: 0x41f0,
    data4: [0x96, 0x85, 0xff, 0x5b, 0xb2, 0x60, 0xdf, 0x2e],
};

// PCI Express Subgroup: 501a4d13-42af-4429-9fd1-a8218c268e20
pub const GUID_SUB_PCIEXPRESS: RawGuid = RawGuid {
    data1: 0x501a_4d13,
    data2: 0x42af,
    data3: 0x4429,
    data4: [0x9f, 0xd1, 0xa8, 0x21, 0x8c, 0x26, 0x8e, 0x20],
};

// PCIe Link State Power Management (ASPM): ee12f906-d277-404b-b6da-e5fa1a576df5
pub const GUID_PCIE_ASPM: RawGuid = RawGuid {
    data1: 0xee12_f906,
    data2: 0xd277,
    data3: 0x404b,
    data4: [0xb6, 0xda, 0xe5, 0xfa, 0x1a, 0x57, 0x6d, 0xf5],
};

// USB Settings Subgroup: 2a737441-1930-4402-8d77-b2bebba308a3
pub const GUID_SUB_USB: RawGuid = RawGuid {
    data1: 0x2a73_7441,
    data2: 0x1930,
    data3: 0x4402,
    data4: [0x8d, 0x77, 0xb2, 0xbe, 0xbb, 0xa3, 0x08, 0xa3],
};

// USB Selective Suspend Setting: 48e6b7a6-50f5-4782-a5d4-53bb8f07e226
pub const GUID_USB_SELECTIVE_SUSPEND: RawGuid = RawGuid {
    data1: 0x48e6_b7a6,
    data2: 0x50f5,
    data3: 0x4782,
    data4: [0xa5, 0xd4, 0x53, 0xbb, 0x8f, 0x07, 0xe2, 0x26],
};

#[derive(Debug, Clone, Copy)]
pub enum Hive {
    Hklm,
    Hkcu,
}

#[derive(Debug, Clone, Copy)]
pub enum SpiBroadcast {
    /// `SPI_SETMOUSE` (`0x0004`) — applies mouse acceleration immediately without reboot.
    MouseAccel { opt: [i32; 3], def: [i32; 3] },
    /// `SPI_SETMENUSHOWDELAY` (`0x006B`) — applies menu show delay immediately without reboot.
    MenuShowDelay { opt_ms: u32, def_ms: u32 },
}

#[derive(Debug, Clone, Copy)]
pub enum Primitive {
    RegDword {
        snap_key: &'static str,
        hive: Hive,
        subkey: &'static str,
        name: &'static str,
        opt: u32,
        /// `None` means delete value when toggled off / set to default.
        def: Option<u32>,
    },
    RegSz {
        snap_key: &'static str,
        hive: Hive,
        subkey: &'static str,
        name: &'static str,
        opt: &'static str,
        def: &'static str,
    },
    RegKvToken {
        snap_key: &'static str,
        hive: Hive,
        subkey: &'static str,
        name: &'static str,
        token: &'static str,
        opt: &'static str,
        def: &'static str,
    },
    PowerPlan {
        opt_guid: RawGuid,
    },
    PowerAcIndex {
        snap_key: &'static str,
        subgroup: RawGuid,
        setting: RawGuid,
        opt: u32,
        def: u32,
    },
}

pub struct TweakSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub requires_reboot: bool,
    pub spi: Option<SpiBroadcast>,
    pub desired_fn: fn(&TweaksConfig) -> Option<bool>,
    pub ops: &'static [Primitive],
}

/// Single source of truth for all 14 proven tweaks (ordered so Balanced Power Plan applies
/// before PCIe ASPM and USB Selective Suspend write their AC value indices).
pub const CATALOG: &[TweakSpec] = &[
    TweakSpec {
        id: "enforce_balanced_power_plan",
        name: "Windows Balanced Power Plan",
        requires_reboot: false,
        spi: None,
        desired_fn: |c| c.enforce_balanced_power_plan,
        ops: &[Primitive::PowerPlan {
            opt_guid: GUID_BALANCED_PLAN,
        }],
    },
    TweakSpec {
        id: "hardware_accelerated_gpu_scheduling",
        name: "Hardware-Accelerated GPU Scheduling (HAGS)",
        requires_reboot: true,
        spi: None,
        desired_fn: |c| c.hardware_accelerated_gpu_scheduling,
        ops: &[Primitive::RegDword {
            snap_key: "hags",
            hive: Hive::Hklm,
            subkey: r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers",
            name: "HwSchMode",
            opt: 2,
            def: Some(1),
        }],
    },
    TweakSpec {
        id: "disable_vbs_memory_integrity",
        name: "Disable VBS / Memory Integrity (HVCI)",
        requires_reboot: true,
        spi: None,
        desired_fn: |c| c.disable_vbs_memory_integrity,
        ops: &[
            Primitive::RegDword {
                snap_key: "vbs",
                hive: Hive::Hklm,
                subkey: r"SYSTEM\CurrentControlSet\Control\DeviceGuard",
                name: "EnableVirtualizationBasedSecurity",
                opt: 0,
                def: Some(1),
            },
            Primitive::RegDword {
                snap_key: "hvci",
                hive: Hive::Hklm,
                subkey: r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity",
                name: "Enabled",
                opt: 0,
                def: Some(1),
            },
        ],
    },
    TweakSpec {
        id: "enable_game_mode",
        name: "Windows Game Mode",
        requires_reboot: false,
        spi: None,
        desired_fn: |c| c.enable_game_mode,
        ops: &[Primitive::RegDword {
            snap_key: "game_mode",
            hive: Hive::Hkcu,
            subkey: r"Software\Microsoft\GameBar",
            name: "AutoGameModeEnabled",
            opt: 1,
            def: Some(0),
        }],
    },
    TweakSpec {
        id: "windowed_game_optimizations",
        name: "Optimizations for Windowed Games",
        requires_reboot: false,
        spi: None,
        desired_fn: |c| c.windowed_game_optimizations,
        ops: &[Primitive::RegKvToken {
            snap_key: "dx_global",
            hive: Hive::Hkcu,
            subkey: r"Software\Microsoft\DirectX\UserGpuPreferences",
            name: "DirectXUserGlobalSettings",
            token: "SwapEffectUpgradeEnable",
            opt: "1",
            def: "0",
        }],
    },
    TweakSpec {
        id: "disable_game_dvr",
        name: "Disable Game DVR & Background Recording",
        requires_reboot: false,
        spi: None,
        desired_fn: |c| c.disable_game_dvr,
        ops: &[
            Primitive::RegDword {
                snap_key: "gamedvr_user",
                hive: Hive::Hkcu,
                subkey: r"System\GameConfigStore",
                name: "GameDVR_Enabled",
                opt: 0,
                def: Some(1),
            },
            Primitive::RegDword {
                snap_key: "gamedvr_policy",
                hive: Hive::Hklm,
                subkey: r"SOFTWARE\Policies\Microsoft\Windows\GameDVR",
                name: "AllowGameDVR",
                opt: 0,
                def: Some(1),
            },
        ],
    },
    TweakSpec {
        id: "disable_mpo",
        name: "Disable Multi-Plane Overlay (MPO)",
        requires_reboot: true,
        spi: None,
        desired_fn: |c| c.disable_mpo,
        ops: &[Primitive::RegDword {
            snap_key: "mpo",
            hive: Hive::Hklm,
            subkey: r"SOFTWARE\Microsoft\Windows\Dwm",
            name: "OverlayTestMode",
            opt: 5,
            def: None,
        }],
    },
    TweakSpec {
        id: "disable_pcie_aspm",
        name: "Disable PCIe Link State Power Management (ASPM)",
        requires_reboot: false,
        spi: None,
        desired_fn: |c| c.disable_pcie_aspm,
        ops: &[Primitive::PowerAcIndex {
            snap_key: "pcie_aspm",
            subgroup: GUID_SUB_PCIEXPRESS,
            setting: GUID_PCIE_ASPM,
            opt: 0,
            def: 1,
        }],
    },
    TweakSpec {
        id: "disable_usb_selective_suspend",
        name: "Disable USB Selective Suspend",
        requires_reboot: false,
        spi: None,
        desired_fn: |c| c.disable_usb_selective_suspend,
        ops: &[Primitive::PowerAcIndex {
            snap_key: "usb_selective_suspend",
            subgroup: GUID_SUB_USB,
            setting: GUID_USB_SELECTIVE_SUSPEND,
            opt: 0,
            def: 1,
        }],
    },
    TweakSpec {
        id: "disable_power_throttling",
        name: "Disable Windows Power Throttling",
        requires_reboot: true,
        spi: None,
        desired_fn: |c| c.disable_power_throttling,
        ops: &[Primitive::RegDword {
            snap_key: "power_throttling",
            hive: Hive::Hklm,
            subkey: r"SYSTEM\CurrentControlSet\Control\Power\PowerThrottling",
            name: "PowerThrottlingOff",
            opt: 1,
            def: Some(0),
        }],
    },
    TweakSpec {
        id: "enable_global_timer_resolution",
        name: "Enable Global Timer Resolution Requests",
        requires_reboot: true,
        spi: None,
        desired_fn: |c| c.enable_global_timer_resolution,
        ops: &[Primitive::RegDword {
            snap_key: "global_timer",
            hive: Hive::Hklm,
            subkey: r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel",
            name: "GlobalTimerResolutionRequests",
            opt: 1,
            def: Some(0),
        }],
    },
    TweakSpec {
        id: "disable_mouse_acceleration",
        name: "Disable Pointer Precision / Mouse Acceleration",
        requires_reboot: false,
        spi: Some(SpiBroadcast::MouseAccel {
            opt: [0, 0, 0],
            def: [6, 10, 1],
        }),
        desired_fn: |c| c.disable_mouse_acceleration,
        ops: &[
            Primitive::RegSz {
                snap_key: "mouse_speed",
                hive: Hive::Hkcu,
                subkey: r"Control Panel\Mouse",
                name: "MouseSpeed",
                opt: "0",
                def: "1",
            },
            Primitive::RegSz {
                snap_key: "mouse_t1",
                hive: Hive::Hkcu,
                subkey: r"Control Panel\Mouse",
                name: "MouseThreshold1",
                opt: "0",
                def: "6",
            },
            Primitive::RegSz {
                snap_key: "mouse_t2",
                hive: Hive::Hkcu,
                subkey: r"Control Panel\Mouse",
                name: "MouseThreshold2",
                opt: "0",
                def: "10",
            },
        ],
    },
    TweakSpec {
        id: "disable_delivery_optimization_p2p",
        name: "Disable Delivery Optimization P2P",
        requires_reboot: false,
        spi: None,
        desired_fn: |c| c.disable_delivery_optimization_p2p,
        ops: &[Primitive::RegDword {
            snap_key: "do_p2p",
            hive: Hive::Hklm,
            subkey: r"SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization",
            name: "DODownloadMode",
            opt: 0,
            def: Some(1),
        }],
    },
    TweakSpec {
        id: "zero_menu_show_delay",
        name: "Zero Menu Show Delay",
        requires_reboot: false,
        spi: Some(SpiBroadcast::MenuShowDelay {
            opt_ms: 0,
            def_ms: 400,
        }),
        desired_fn: |c| c.zero_menu_show_delay,
        ops: &[Primitive::RegSz {
            snap_key: "menu_delay",
            hive: Hive::Hkcu,
            subkey: r"Control Panel\Desktop",
            name: "MenuShowDelay",
            opt: "0",
            def: "400",
        }],
    },
];

/// Status of a single tweak when comparing live Windows state against desired config.
#[derive(Debug, Clone)]
pub struct TweakStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub desired: Option<bool>,
    pub current_is_optimized: Option<bool>,
    pub current_detail: String,
    pub desired_detail: String,
    pub requires_reboot: bool,
}

impl TweakStatus {
    pub fn state_label(&self) -> &'static str {
        match (self.desired, self.current_is_optimized) {
            (None, _) => "SKIPPED",
            (Some(want), Some(cur)) if want == cur => "OK",
            (Some(_), Some(_)) => "DRIFT",
            (Some(_), None) => "UNKNOWN",
        }
    }
}

/// TOML-safe tagged enum for exact pre-change registry values (no `null` required).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state")]
pub enum BackupValue {
    Absent,
    Dword { value: u32 },
    Sz { value: String },
}

/// Complete pristine pre-change snapshot captured once before the first `apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreChangeSnapshot {
    #[serde(default)]
    pub active_power_scheme_guid: String,
    #[serde(default)]
    pub power_ac_indices: BTreeMap<String, u32>,
    #[serde(default)]
    pub registry_values: BTreeMap<String, BackupValue>,
}

/// Updates or inserts `SwapEffectUpgradeEnable=<0|1>` inside semicolon-delimited
/// `DirectXUserGlobalSettings` while preserving all other user keys.
pub fn upsert_directx_global_setting(existing: &str, key: &str, value: &str) -> String {
    let mut parts: Vec<String> = existing
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .collect();

    let mut replaced = false;
    for part in &mut parts {
        if let Some((k, _)) = part.split_once('=') {
            if k.eq_ignore_ascii_case(key) {
                *part = format!("{}={}", key, value);
                replaced = true;
            }
        }
    }
    if !replaced {
        parts.push(format!("{}={}", key, value));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("{};", parts.join(";"))
    }
}

pub fn read_directx_global_setting<'a>(existing: &'a str, key: &str) -> Option<&'a str> {
    for part in existing.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.eq_ignore_ascii_case(key) {
                return Some(v);
            }
        }
    }
    None
}

pub fn ensure_prechange_snapshot() -> Result<bool, String> {
    let path = Path::new(PRECHANGE_SNAPSHOT_FILE);
    if path.exists() {
        return Ok(false);
    }
    fs::create_dir_all(BACKUPS_DIR)
        .map_err(|e| format!("Failed to create '{}': {}", BACKUPS_DIR, e))?;
    let snap = platform::capture_snapshot()?;
    let body = toml::to_string_pretty(&snap)
        .map_err(|e| format!("Failed to serialize pre-change snapshot: {}", e))?;
    fs::write(path, body).map_err(|e| format!("Failed to write '{}': {}", path.display(), e))?;
    Ok(true)
}

pub fn get_all_status(cfg: &TweaksConfig) -> Vec<TweakStatus> {
    CATALOG
        .iter()
        .map(|spec| platform::eval_spec(spec, (spec.desired_fn)(cfg)))
        .collect()
}

pub fn apply_all(cfg: &TweaksConfig, dry_run: bool) -> Result<(usize, bool), String> {
    if !dry_run {
        let created = ensure_prechange_snapshot()?;
        if created {
            println!(
                "[backup] Captured pristine pre-change system snapshot -> {}",
                PRECHANGE_SNAPSHOT_FILE
            );
        }
    }

    let mut changed = 0usize;
    let mut needs_reboot = false;

    for spec in CATALOG {
        let Some(desired) = (spec.desired_fn)(cfg) else {
            continue;
        };
        let status = platform::eval_spec(spec, Some(desired));
        if status.state_label() == "OK" {
            continue;
        }
        if dry_run {
            println!(
                "  [dry-run] Would set {} -> {} (current: {})",
                status.name, status.desired_detail, status.current_detail
            );
            changed += 1;
            if status.requires_reboot {
                needs_reboot = true;
            }
        } else {
            platform::apply_spec(spec, desired)?;
            println!("  [applied] {} -> {}", status.name, status.desired_detail);
            changed += 1;
            if status.requires_reboot {
                needs_reboot = true;
            }
        }
    }

    Ok((changed, needs_reboot))
}

pub fn restore_from_snapshot() -> Result<bool, String> {
    let path = PathBuf::from(PRECHANGE_SNAPSHOT_FILE);
    if !path.exists() {
        return Err(format!(
            "No pre-change snapshot found at '{}'. Nothing to restore.",
            path.display()
        ));
    }
    let content = fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read '{}': {}", path.display(), e))?;
    let snap: PreChangeSnapshot = toml::from_str(&content)
        .map_err(|e| format!("Failed to parse '{}': {}", path.display(), e))?;

    platform::restore_snapshot(&snap)?;
    Ok(true)
}

// ============================================================================
// Windows Native Implementation (Direct winreg + powrprof.dll + user32.dll FFI)
// ============================================================================
#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::io::ErrorKind;
    use std::ptr;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows_sys::Win32::System::Power::{
        PowerGetActiveScheme, PowerReadACValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_SETMENUSHOWDELAY, SPI_SETMOUSE, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
        SystemParametersInfoW,
    };
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE};
    use winreg::{HKEY, RegKey};

    fn to_win_guid(g: RawGuid) -> GUID {
        GUID {
            data1: g.data1,
            data2: g.data2,
            data3: g.data3,
            data4: g.data4,
        }
    }

    fn guid_eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    fn guid_to_string(g: &GUID) -> String {
        format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            g.data1,
            g.data2,
            g.data3,
            g.data4[0],
            g.data4[1],
            g.data4[2],
            g.data4[3],
            g.data4[4],
            g.data4[5],
            g.data4[6],
            g.data4[7]
        )
    }

    fn parse_guid(s: &str) -> Result<GUID, String> {
        let clean: String = s
            .chars()
            .filter(|c| *c != '-' && *c != '{' && *c != '}')
            .collect();
        if clean.len() != 32 {
            return Err(format!("Invalid GUID string: '{}'", s));
        }
        let data1 = u32::from_str_radix(&clean[0..8], 16).map_err(|e| e.to_string())?;
        let data2 = u16::from_str_radix(&clean[8..12], 16).map_err(|e| e.to_string())?;
        let data3 = u16::from_str_radix(&clean[12..16], 16).map_err(|e| e.to_string())?;
        let mut data4 = [0u8; 8];
        for i in 0..8 {
            data4[i] = u8::from_str_radix(&clean[16 + i * 2..18 + i * 2], 16)
                .map_err(|e| e.to_string())?;
        }
        Ok(GUID {
            data1,
            data2,
            data3,
            data4,
        })
    }

    fn hive_key(h: Hive) -> HKEY {
        match h {
            Hive::Hklm => HKEY_LOCAL_MACHINE,
            Hive::Hkcu => HKEY_CURRENT_USER,
        }
    }

    fn power_get_active_scheme() -> Result<GUID, String> {
        unsafe {
            let mut ptr_guid: *mut GUID = ptr::null_mut();
            let rc = PowerGetActiveScheme(ptr::null_mut(), &mut ptr_guid);
            if rc != ERROR_SUCCESS || ptr_guid.is_null() {
                return Err(format!("PowerGetActiveScheme failed with Win32 error {}", rc));
            }
            let guid = *ptr_guid;
            LocalFree(ptr_guid as HLOCAL);
            Ok(guid)
        }
    }

    fn power_set_active_scheme(scheme: &GUID) -> Result<(), String> {
        unsafe {
            let rc = PowerSetActiveScheme(ptr::null_mut(), scheme as *const GUID);
            if rc != ERROR_SUCCESS {
                return Err(format!("PowerSetActiveScheme failed with Win32 error {}", rc));
            }
            Ok(())
        }
    }

    fn power_read_ac_index(subgroup: &GUID, setting: &GUID) -> Result<u32, String> {
        let active = power_get_active_scheme()?;
        unsafe {
            let mut val: u32 = 0;
            let rc = PowerReadACValueIndex(
                ptr::null_mut(),
                &active as *const GUID,
                subgroup as *const GUID,
                setting as *const GUID,
                &mut val,
            );
            if rc != ERROR_SUCCESS {
                return Err(format!("PowerReadACValueIndex failed with Win32 error {}", rc));
            }
            Ok(val)
        }
    }

    fn power_write_ac_index(subgroup: &GUID, setting: &GUID, value: u32) -> Result<(), String> {
        let active = power_get_active_scheme()?;
        unsafe {
            let rc = PowerWriteACValueIndex(
                ptr::null_mut(),
                &active as *const GUID,
                subgroup as *const GUID,
                setting as *const GUID,
                value,
            );
            if rc != ERROR_SUCCESS {
                return Err(format!(
                    "PowerWriteACValueIndex failed with Win32 error {}",
                    rc
                ));
            }
            let rc2 = PowerSetActiveScheme(ptr::null_mut(), &active as *const GUID);
            if rc2 != ERROR_SUCCESS {
                return Err(format!(
                    "PowerSetActiveScheme (commit) failed with Win32 error {}",
                    rc2
                ));
            }
            Ok(())
        }
    }

    fn read_reg_dword(hive: Hive, subkey: &str, name: &str) -> Option<u32> {
        let h = RegKey::predef(hive_key(hive));
        let k = h.open_subkey_with_flags(subkey, KEY_READ).ok()?;
        k.get_value::<u32, _>(name).ok()
    }

    fn read_reg_sz(hive: Hive, subkey: &str, name: &str) -> Option<String> {
        let h = RegKey::predef(hive_key(hive));
        let k = h.open_subkey_with_flags(subkey, KEY_READ).ok()?;
        k.get_value::<String, _>(name).ok()
    }

    fn write_reg_dword(hive: Hive, subkey: &str, name: &str, val: u32) -> Result<(), String> {
        let h = RegKey::predef(hive_key(hive));
        let (k, _) = h
            .create_subkey(subkey)
            .map_err(|e| format!("Failed to open/create '{}': {}", subkey, e))?;
        k.set_value(name, &val)
            .map_err(|e| format!("Failed to write DWORD {}\\{}: {}", subkey, name, e))
    }

    fn write_reg_sz(hive: Hive, subkey: &str, name: &str, val: &str) -> Result<(), String> {
        let h = RegKey::predef(hive_key(hive));
        let (k, _) = h
            .create_subkey(subkey)
            .map_err(|e| format!("Failed to open/create '{}': {}", subkey, e))?;
        k.set_value(name, &val)
            .map_err(|e| format!("Failed to write SZ {}\\{}: {}", subkey, name, e))
    }

    fn delete_reg_value(hive: Hive, subkey: &str, name: &str) -> Result<(), String> {
        let h = RegKey::predef(hive_key(hive));
        match h.open_subkey_with_flags(subkey, KEY_WRITE) {
            Ok(k) => match k.delete_value(name) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("Failed to delete {}\\{}: {}", subkey, name, e)),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Failed to open '{}': {}", subkey, e)),
        }
    }

    fn apply_spi(spi: SpiBroadcast, enable_optimized: bool) {
        let flags = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
        unsafe {
            match spi {
                SpiBroadcast::MouseAccel { opt, def } => {
                    let mut params = if enable_optimized { opt } else { def };
                    SystemParametersInfoW(
                        SPI_SETMOUSE,
                        0,
                        params.as_mut_ptr() as *mut c_void,
                        flags,
                    );
                }
                SpiBroadcast::MenuShowDelay { opt_ms, def_ms } => {
                    let ms = if enable_optimized { opt_ms } else { def_ms };
                    SystemParametersInfoW(SPI_SETMENUSHOWDELAY, ms, ptr::null_mut(), flags);
                }
            }
        }
    }

    pub fn eval_spec(spec: &TweakSpec, desired: Option<bool>) -> TweakStatus {
        let mut all_opt = true;
        let mut any_unknown = false;
        let mut cur_parts = Vec::new();
        let mut des_parts = Vec::new();
        let want_opt = desired.unwrap_or(true);

        for op in spec.ops {
            match *op {
                Primitive::RegDword {
                    hive,
                    subkey,
                    name,
                    opt,
                    def,
                    ..
                } => {
                    let v = read_reg_dword(hive, subkey, name);
                    if v != Some(opt) {
                        all_opt = false;
                    }
                    cur_parts.push(format!("{}={:?}", name, v));
                    des_parts.push(if want_opt {
                        format!("{}={}", name, opt)
                    } else {
                        match def {
                            Some(d) => format!("{}={}", name, d),
                            None => format!("{}=<absent>", name),
                        }
                    });
                }
                Primitive::RegSz {
                    hive,
                    subkey,
                    name,
                    opt,
                    def,
                    ..
                } => {
                    let v = read_reg_sz(hive, subkey, name);
                    if v.as_deref() != Some(opt) {
                        all_opt = false;
                    }
                    cur_parts.push(format!("{}={:?}", name, v));
                    des_parts.push(format!(
                        "{}=\"{}\"",
                        name,
                        if want_opt { opt } else { def }
                    ));
                }
                Primitive::RegKvToken {
                    hive,
                    subkey,
                    name,
                    token,
                    opt,
                    def,
                    ..
                } => {
                    let s = read_reg_sz(hive, subkey, name).unwrap_or_default();
                    let tok = read_directx_global_setting(&s, token);
                    if tok != Some(opt) {
                        all_opt = false;
                    }
                    cur_parts.push(format!("{}={:?}", token, tok));
                    des_parts.push(format!("{}={}", token, if want_opt { opt } else { def }));
                }
                Primitive::PowerPlan { opt_guid } => {
                    let target = to_win_guid(opt_guid);
                    match power_get_active_scheme() {
                        Ok(g) => {
                            if !guid_eq(&g, &target) {
                                all_opt = false;
                            }
                            cur_parts.push(guid_to_string(&g));
                        }
                        Err(e) => {
                            any_unknown = true;
                            cur_parts.push(format!("ERR: {}", e));
                        }
                    }
                    des_parts.push(if want_opt {
                        format!("{} (Balanced)", guid_to_string(&target))
                    } else {
                        "Non-enforced".to_string()
                    });
                }
                Primitive::PowerAcIndex {
                    subgroup,
                    setting,
                    opt,
                    def,
                    ..
                } => {
                    let sg = to_win_guid(subgroup);
                    let st = to_win_guid(setting);
                    match power_read_ac_index(&sg, &st) {
                        Ok(v) => {
                            if v != opt {
                                all_opt = false;
                            }
                            cur_parts.push(format!("AC index={}", v));
                        }
                        Err(e) => {
                            any_unknown = true;
                            cur_parts.push(format!("ERR: {}", e));
                        }
                    }
                    des_parts.push(format!("AC index={}", if want_opt { opt } else { def }));
                }
            }
        }

        TweakStatus {
            id: spec.id,
            name: spec.name,
            desired,
            current_is_optimized: if any_unknown { None } else { Some(all_opt) },
            current_detail: cur_parts.join(", "),
            desired_detail: if desired.is_none() {
                "-".to_string()
            } else {
                des_parts.join(", ")
            },
            requires_reboot: spec.requires_reboot,
        }
    }

    pub fn apply_spec(spec: &TweakSpec, enable_optimized: bool) -> Result<(), String> {
        for op in spec.ops {
            match *op {
                Primitive::RegDword {
                    hive,
                    subkey,
                    name,
                    opt,
                    def,
                    ..
                } => {
                    if enable_optimized {
                        write_reg_dword(hive, subkey, name, opt)?;
                    } else if let Some(d) = def {
                        write_reg_dword(hive, subkey, name, d)?;
                    } else {
                        delete_reg_value(hive, subkey, name)?;
                    }
                }
                Primitive::RegSz {
                    hive,
                    subkey,
                    name,
                    opt,
                    def,
                    ..
                } => {
                    write_reg_sz(hive, subkey, name, if enable_optimized { opt } else { def })?;
                }
                Primitive::RegKvToken {
                    hive,
                    subkey,
                    name,
                    token,
                    opt,
                    def,
                    ..
                } => {
                    let existing = read_reg_sz(hive, subkey, name).unwrap_or_default();
                    let updated = upsert_directx_global_setting(
                        &existing,
                        token,
                        if enable_optimized { opt } else { def },
                    );
                    write_reg_sz(hive, subkey, name, &updated)?;
                }
                Primitive::PowerPlan { opt_guid } => {
                    if enable_optimized {
                        power_set_active_scheme(&to_win_guid(opt_guid))?;
                    }
                }
                Primitive::PowerAcIndex {
                    subgroup,
                    setting,
                    opt,
                    def,
                    ..
                } => {
                    power_write_ac_index(
                        &to_win_guid(subgroup),
                        &to_win_guid(setting),
                        if enable_optimized { opt } else { def },
                    )?;
                }
            }
        }
        if let Some(spi) = spec.spi {
            apply_spi(spi, enable_optimized);
        }
        Ok(())
    }

    pub fn capture_snapshot() -> Result<PreChangeSnapshot, String> {
        let active_power_scheme_guid = power_get_active_scheme()
            .map(|g| guid_to_string(&g))
            .unwrap_or_default();
        let mut power_ac_indices = BTreeMap::new();
        let mut registry_values = BTreeMap::new();

        for spec in CATALOG {
            for op in spec.ops {
                match *op {
                    Primitive::RegDword {
                        snap_key,
                        hive,
                        subkey,
                        name,
                        ..
                    } => {
                        let val = match read_reg_dword(hive, subkey, name) {
                            Some(v) => BackupValue::Dword { value: v },
                            None => BackupValue::Absent,
                        };
                        registry_values.insert(snap_key.to_string(), val);
                    }
                    Primitive::RegSz {
                        snap_key,
                        hive,
                        subkey,
                        name,
                        ..
                    }
                    | Primitive::RegKvToken {
                        snap_key,
                        hive,
                        subkey,
                        name,
                        ..
                    } => {
                        let val = match read_reg_sz(hive, subkey, name) {
                            Some(v) => BackupValue::Sz { value: v },
                            None => BackupValue::Absent,
                        };
                        registry_values.insert(snap_key.to_string(), val);
                    }
                    Primitive::PowerAcIndex {
                        snap_key,
                        subgroup,
                        setting,
                        ..
                    } => {
                        if let Ok(idx) =
                            power_read_ac_index(&to_win_guid(subgroup), &to_win_guid(setting))
                        {
                            power_ac_indices.insert(snap_key.to_string(), idx);
                        }
                    }
                    Primitive::PowerPlan { .. } => {}
                }
            }
        }

        Ok(PreChangeSnapshot {
            active_power_scheme_guid,
            power_ac_indices,
            registry_values,
        })
    }

    pub fn restore_snapshot(snap: &PreChangeSnapshot) -> Result<(), String> {
        if !snap.active_power_scheme_guid.is_empty() {
            let guid = parse_guid(&snap.active_power_scheme_guid)?;
            power_set_active_scheme(&guid)?;
        }

        for spec in CATALOG {
            for op in spec.ops {
                match *op {
                    Primitive::RegDword {
                        snap_key,
                        hive,
                        subkey,
                        name,
                        ..
                    } => {
                        if let Some(val) = snap.registry_values.get(snap_key) {
                            match val {
                                BackupValue::Absent => delete_reg_value(hive, subkey, name)?,
                                BackupValue::Dword { value } => {
                                    write_reg_dword(hive, subkey, name, *value)?
                                }
                                BackupValue::Sz { value } => {
                                    write_reg_sz(hive, subkey, name, value)?
                                }
                            }
                        }
                    }
                    Primitive::RegSz {
                        snap_key,
                        hive,
                        subkey,
                        name,
                        ..
                    }
                    | Primitive::RegKvToken {
                        snap_key,
                        hive,
                        subkey,
                        name,
                        ..
                    } => {
                        if let Some(val) = snap.registry_values.get(snap_key) {
                            match val {
                                BackupValue::Absent => delete_reg_value(hive, subkey, name)?,
                                BackupValue::Sz { value } => {
                                    write_reg_sz(hive, subkey, name, value)?
                                }
                                BackupValue::Dword { value } => {
                                    write_reg_dword(hive, subkey, name, *value)?
                                }
                            }
                        }
                    }
                    Primitive::PowerAcIndex {
                        snap_key,
                        subgroup,
                        setting,
                        ..
                    } => {
                        if let Some(&idx) = snap.power_ac_indices.get(snap_key) {
                            power_write_ac_index(
                                &to_win_guid(subgroup),
                                &to_win_guid(setting),
                                idx,
                            )?;
                        }
                    }
                    Primitive::PowerPlan { .. } => {}
                }
            }
            // Broadcast restored UI settings immediately via SystemParametersInfoW
            if let Some(spi) = spec.spi {
                match spi {
                    SpiBroadcast::MouseAccel { .. } => {
                        let t1 = read_reg_sz(Hive::Hkcu, r"Control Panel\Mouse", "MouseThreshold1")
                            .and_then(|s| s.parse::<i32>().ok())
                            .unwrap_or(6);
                        let t2 = read_reg_sz(Hive::Hkcu, r"Control Panel\Mouse", "MouseThreshold2")
                            .and_then(|s| s.parse::<i32>().ok())
                            .unwrap_or(10);
                        let sp = read_reg_sz(Hive::Hkcu, r"Control Panel\Mouse", "MouseSpeed")
                            .and_then(|s| s.parse::<i32>().ok())
                            .unwrap_or(1);
                        apply_spi(
                            SpiBroadcast::MouseAccel {
                                opt: [t1, t2, sp],
                                def: [t1, t2, sp],
                            },
                            true,
                        );
                    }
                    SpiBroadcast::MenuShowDelay { .. } => {
                        let ms = read_reg_sz(Hive::Hkcu, r"Control Panel\Desktop", "MenuShowDelay")
                            .and_then(|s| s.parse::<u32>().ok())
                            .unwrap_or(400);
                        apply_spi(
                            SpiBroadcast::MenuShowDelay {
                                opt_ms: ms,
                                def_ms: ms,
                            },
                            true,
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

// ============================================================================
// Non-Windows Compile Stub (allows `cargo check` / `cargo test` on Linux/macOS)
// ============================================================================
#[cfg(not(windows))]
mod platform {
    use super::*;

    pub fn eval_spec(spec: &TweakSpec, desired: Option<bool>) -> TweakStatus {
        TweakStatus {
            id: spec.id,
            name: spec.name,
            desired,
            current_is_optimized: None,
            current_detail: "N/A (non-Windows host)".to_string(),
            desired_detail: format!("{:?}", desired),
            requires_reboot: spec.requires_reboot,
        }
    }

    pub fn apply_spec(_spec: &TweakSpec, _enable_optimized: bool) -> Result<(), String> {
        Err("System tweaks can only be applied on Windows 11.".to_string())
    }

    pub fn capture_snapshot() -> Result<PreChangeSnapshot, String> {
        Err("System snapshot capture is only supported on Windows 11.".to_string())
    }

    pub fn restore_snapshot(_snap: &PreChangeSnapshot) -> Result<(), String> {
        Err("System snapshot restore is only supported on Windows 11.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_all_14_tweaks_with_unique_ids() {
        assert_eq!(CATALOG.len(), 14);
        let mut ids = std::collections::BTreeSet::new();
        for spec in CATALOG {
            assert!(ids.insert(spec.id), "Duplicate tweak id: {}", spec.id);
        }
    }

    #[test]
    fn directx_global_settings_preserves_other_keys() {
        let orig = "VRROptimizeEnable=0;AutoHDREnable=1;";
        let updated = upsert_directx_global_setting(orig, "SwapEffectUpgradeEnable", "1");
        assert_eq!(
            updated,
            "VRROptimizeEnable=0;AutoHDREnable=1;SwapEffectUpgradeEnable=1;"
        );
        assert_eq!(
            read_directx_global_setting(&updated, "SwapEffectUpgradeEnable"),
            Some("1")
        );

        let reverted = upsert_directx_global_setting(&updated, "SwapEffectUpgradeEnable", "0");
        assert_eq!(
            reverted,
            "VRROptimizeEnable=0;AutoHDREnable=1;SwapEffectUpgradeEnable=0;"
        );
    }

    #[test]
    fn prechange_snapshot_roundtrips_cleanly_through_toml() {
        let mut reg = BTreeMap::new();
        reg.insert("mpo".to_string(), BackupValue::Absent);
        reg.insert("hags".to_string(), BackupValue::Dword { value: 2 });
        reg.insert(
            "menu_delay".to_string(),
            BackupValue::Sz {
                value: "400".to_string(),
            },
        );

        let mut ac = BTreeMap::new();
        ac.insert("pcie_aspm".to_string(), 1);
        ac.insert("usb_selective_suspend".to_string(), 1);

        let snap = PreChangeSnapshot {
            active_power_scheme_guid: "381b4222-f694-41f0-9685-ff5bb260df2e".to_string(),
            power_ac_indices: ac,
            registry_values: reg,
        };

        let serialized = toml::to_string_pretty(&snap).expect("TOML serialize snapshot");
        let parsed: PreChangeSnapshot =
            toml::from_str(&serialized).expect("TOML deserialize snapshot");
        assert_eq!(snap, parsed);
    }
}
