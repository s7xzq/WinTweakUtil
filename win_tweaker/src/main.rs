use std::env;
use std::fs;
use std::path::Path;
use std::process;
use win_tweaker::config::{
    Config, DEFAULT_CONFIG_PATH, get_active_profile, list_profiles, profile_path,
    resolve_config_path, set_active_profile, validate_profile_name,
};
use win_tweaker::{browsers, fonts, tweaks};

fn print_usage() {
    println!(
        r#"win_tweaker — Zero-overhead declarative Windows 11 tweaker & SFNT font utility

USAGE:
  win_tweaker init [--profile <name>] [--preset <name>] [--config <path>]
  win_tweaker status [--profile <name>] [--config <path>]
  win_tweaker apply [--profile <name>] [--config <path>] [--dry-run]
  win_tweaker restore [--all | --tweaks | --fonts | --browsers]
  win_tweaker profile <list | create | show | use | delete> ...

PROFILE COMMANDS:
  win_tweaker profile list
  win_tweaker profile create <name> [--from <preset_or_profile>]
  win_tweaker profile show <name>
  win_tweaker profile use <name>
  win_tweaker profile delete <name>

BUILT-IN PRESETS:
  9800x3d-gaming   (default) All 14 proven tweaks for Ryzen 7 9800X3D + RTX 4080 Super
  security-safe    Gaming & latency tweaks while keeping VBS / Memory Integrity enabled
  stock            Windows 11 stock defaults (all optional tweaks toggled off)
"#
    );
}

fn take_flag(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn cmd_init(args: &[String]) -> Result<(), String> {
    let profile = take_flag(args, "--profile");
    let preset = take_flag(args, "--preset").unwrap_or_else(|| "9800x3d-gaming".to_string());
    let config_flag = take_flag(args, "--config");

    let (target_path, name) = if let Some(ref p) = profile {
        validate_profile_name(p)?;
        (profile_path(p), p.clone())
    } else if let Some(ref c) = config_flag {
        (Path::new(c).to_path_buf(), preset.clone())
    } else {
        (Path::new(DEFAULT_CONFIG_PATH).to_path_buf(), preset.clone())
    };

    let cfg = Config::from_preset(&preset, &name)?;
    cfg.save(&target_path)?;
    println!(
        "Initialized config '{}' (preset: {}).",
        target_path.display(),
        preset
    );
    Ok(())
}

fn cmd_status(args: &[String]) -> Result<(), String> {
    let profile = take_flag(args, "--profile");
    let config_flag = take_flag(args, "--config");
    let cfg_path = resolve_config_path(profile.as_deref(), config_flag.as_deref())?;
    let cfg = Config::load(&cfg_path)?;

    println!("Profile: {} ({})", cfg.meta.name, cfg_path.display());
    println!(
        "{:<48} {:<8} {:<34} {}",
        "TWEAK", "STATUS", "LIVE STATE", "DESIRED"
    );
    println!("{}", "-".repeat(120));

    let statuses = tweaks::get_all_status(&cfg.tweaks);
    let mut drifted = 0usize;
    for st in &statuses {
        let label = st.state_label();
        if label == "DRIFT" {
            drifted += 1;
        }
        println!(
            "{:<48} {:<8} {:<34} {}",
            st.name, label, st.current_detail, st.desired_detail
        );
    }

    println!("{}", "-".repeat(120));
    println!(
        "Summary: {} drifted | Fonts patching: {} | Browser overrides: {}",
        drifted,
        if cfg.fonts.enabled { "enabled" } else { "disabled" },
        if cfg.browsers.enabled { "enabled" } else { "disabled" }
    );
    Ok(())
}

fn cmd_apply(args: &[String]) -> Result<(), String> {
    let profile = take_flag(args, "--profile");
    let config_flag = take_flag(args, "--config");
    let dry_run = has_flag(args, "--dry-run");
    let cfg_path = resolve_config_path(profile.as_deref(), config_flag.as_deref())?;
    let cfg = Config::load(&cfg_path)?;

    println!(
        "Applying profile '{}' from '{}'{}:",
        cfg.meta.name,
        cfg_path.display(),
        if dry_run { " [DRY RUN]" } else { "" }
    );

    // 1. Reconcile system tweaks (captures pristine pre-change snapshot on first run)
    let (changed_tweaks, needs_reboot) = tweaks::apply_all(&cfg.tweaks, dry_run)?;
    if changed_tweaks == 0 {
        println!("  [tweaks] All managed tweaks already match desired state.");
    }

    // 2. Patch & install system-wide fonts if enabled
    let patched_fonts = fonts::apply_fonts(&cfg.fonts, dry_run)?;

    // 3. Apply browser overrides if enabled
    browsers::apply_browsers(&cfg.browsers, dry_run)?;

    println!(
        "\nDone. Reconciled {} tweak(s), {} font style(s).",
        changed_tweaks, patched_fonts
    );
    if needs_reboot || patched_fonts > 0 {
        println!("Note: A Windows reboot (or sign-out/sign-in) is required for kernel/DWM/font changes to take full effect.");
    }
    Ok(())
}

fn cmd_restore(args: &[String]) -> Result<(), String> {
    let flag_tweaks = has_flag(args, "--tweaks");
    let flag_fonts = has_flag(args, "--fonts");
    let flag_browsers = has_flag(args, "--browsers");
    let restore_all = has_flag(args, "--all") || (!flag_tweaks && !flag_fonts && !flag_browsers);

    if restore_all || flag_tweaks {
        match tweaks::restore_from_snapshot() {
            Ok(_) => println!("[restore] Restored all 14 system tweaks from pre-change snapshot."),
            Err(e) => {
                if flag_tweaks {
                    return Err(e);
                } else {
                    println!("[restore] Tweaks skipped: {}", e);
                }
            }
        }
    }

    if restore_all || flag_fonts {
        fonts::restore_fonts()?;
        println!("[restore] Restored Windows font registry mappings.");
    }

    if restore_all || flag_browsers {
        let ext_dir = Config::load(Path::new(DEFAULT_CONFIG_PATH))
            .ok()
            .map(|c| c.browsers.chromium_extension_dir);
        let count = browsers::restore_browsers(ext_dir.as_deref())?;
        println!("[restore] Cleaned {} browser override target(s).", count);
    }

    println!("Restore complete. Reboot Windows to finalize kernel and font cache rollback.");
    Ok(())
}

fn cmd_profile(args: &[String]) -> Result<(), String> {
    let Some(sub) = args.first().map(|s| s.as_str()) else {
        return Err("Missing profile subcommand (list | create | show | use | delete).".into());
    };
    let rest = &args[1..];

    match sub {
        "list" => {
            let profiles = list_profiles()?;
            let active = get_active_profile();
            if profiles.is_empty() {
                println!(
                    "No saved profiles in 'profiles/'. Run `win_tweaker profile create <name>`."
                );
            } else {
                for p in profiles {
                    let marker = if active.as_deref() == Some(p.as_str()) {
                        "* "
                    } else {
                        "  "
                    };
                    println!("{}{}", marker, p);
                }
            }
            Ok(())
        }
        "create" => {
            let name = rest.first().ok_or_else(|| {
                "Usage: win_tweaker profile create <name> [--from <preset_or_profile>]".to_string()
            })?;
            validate_profile_name(name)?;
            let from = take_flag(rest, "--from").unwrap_or_else(|| "9800x3d-gaming".to_string());
            let path = profile_path(name);
            if path.exists() {
                return Err(format!(
                    "Profile '{}' already exists at '{}'.",
                    name,
                    path.display()
                ));
            }
            let cfg = Config::from_preset(&from, name)?;
            cfg.save(&path)?;
            println!(
                "Created profile '{}' from '{}' -> {}",
                name,
                from,
                path.display()
            );
            Ok(())
        }
        "show" => {
            let name = rest
                .first()
                .ok_or_else(|| "Usage: win_tweaker profile show <name>".to_string())?;
            validate_profile_name(name)?;
            let path = profile_path(name);
            let content = fs::read_to_string(&path)
                .map_err(|e| format!("Failed to read profile '{}': {}", path.display(), e))?;
            print!("{}", content);
            Ok(())
        }
        "use" => {
            let name = rest
                .first()
                .ok_or_else(|| "Usage: win_tweaker profile use <name>".to_string())?;
            set_active_profile(name)?;
            println!(
                "Activated profile '{}' (synced to '{}'). Run `win_tweaker apply` to reconcile live state.",
                name, DEFAULT_CONFIG_PATH
            );
            Ok(())
        }
        "delete" => {
            let name = rest
                .first()
                .ok_or_else(|| "Usage: win_tweaker profile delete <name>".to_string())?;
            validate_profile_name(name)?;
            let path = profile_path(name);
            if !path.exists() {
                return Err(format!("Profile '{}' does not exist.", name));
            }
            fs::remove_file(&path)
                .map_err(|e| format!("Failed to delete '{}': {}", path.display(), e))?;
            println!("Deleted profile '{}'.", name);
            Ok(())
        }
        other => Err(format!("Unknown profile subcommand: '{}'", other)),
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        print_usage();
        return Ok(());
    };
    let rest = &args[1..];

    match cmd {
        "init" => cmd_init(rest),
        "status" => cmd_status(rest),
        "apply" => cmd_apply(rest),
        "restore" => cmd_restore(rest),
        "profile" => cmd_profile(rest),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => Err(format!(
            "Unknown command '{}'. Run `win_tweaker --help` for usage.",
            other
        )),
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("Error: {}", err);
        process::exit(1);
    }
}
