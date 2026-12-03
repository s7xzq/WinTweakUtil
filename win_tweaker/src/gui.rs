//! Native dark-mode GUI for `win_tweaker` (`eframe` / `egui` + `rfd` native file picker).
//! Launches automatically when `win_tweaker.exe` is double-clicked with no CLI arguments.
//! Exits completely when closed — 0% background CPU/RAM/interrupt overhead.

use crate::browsers::{self, GeckoProfile};
use crate::config::{
    Config, DEFAULT_CONFIG_PATH, TweaksConfig, get_active_profile, list_profiles, profile_path,
    set_active_profile, validate_profile_name,
};
use crate::fonts::{self, FONT_BACKUP_FILE};
use crate::tweaks::{self, PRECHANGE_SNAPSHOT_FILE, TweakStatus};
use eframe::egui;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Tweaks,
    Fonts,
    Browsers,
}

pub fn run_gui() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("win_tweaker — Windows 11 Tweaker & Font Utility")
            .with_inner_size([980.0, 720.0])
            .with_min_inner_size([760.0, 540.0]),
        ..Default::default()
    };

    eframe::run_native(
        "win_tweaker",
        options,
        Box::new(|cc| Ok(Box::new(TweakerApp::new(cc)))),
    )
    .map_err(|e| format!("Failed to launch GUI: {}", e))
}

struct TweakerApp {
    tab: ActiveTab,
    config: Config,
    active_config_path: PathBuf,
    profiles: Vec<String>,
    selected_profile: String,
    new_profile_name: String,
    new_profile_preset: String,
    statuses: Vec<TweakStatus>,
    gecko_profiles: Vec<GeckoProfile>,
    log_lines: Vec<String>,
    dirty: bool,
}

impl TweakerApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.window_rounding = egui::Rounding::same(6.0);
        cc.egui_ctx.set_visuals(visuals);

        let profiles = list_profiles().unwrap_or_default();
        let active_name = get_active_profile().unwrap_or_else(|| "default (tweaks.toml)".into());
        let default_path = PathBuf::from(DEFAULT_CONFIG_PATH);

        let (config, init_msg) = if default_path.exists() {
            match Config::load(&default_path) {
                Ok(c) => (c, format!("Loaded '{}'.", default_path.display())),
                Err(e) => (
                    Config::default(),
                    format!("Loaded defaults (could not parse tweaks.toml: {}).", e),
                ),
            }
        } else {
            let c = Config::default();
            let _ = c.save(&default_path);
            (
                c,
                "Initialized default tweaks.toml for Ryzen 7 9800X3D + RTX 4080 Super.".to_string(),
            )
        };

        let statuses = tweaks::get_all_status(&config.tweaks);
        let gecko_profiles = browsers::discover_gecko_profiles();

        Self {
            tab: ActiveTab::Tweaks,
            config,
            active_config_path: default_path,
            profiles,
            selected_profile: active_name,
            new_profile_name: String::new(),
            new_profile_preset: "9800x3d-gaming".to_string(),
            statuses,
            gecko_profiles,
            log_lines: vec![init_msg],
            dirty: false,
        }
    }

    fn log(&mut self, msg: impl Into<String>) {
        self.log_lines.push(msg.into());
        if self.log_lines.len() > 80 {
            let excess = self.log_lines.len() - 80;
            self.log_lines.drain(0..excess);
        }
    }

    fn refresh_status(&mut self) {
        self.statuses = tweaks::get_all_status(&self.config.tweaks);
        self.gecko_profiles = browsers::discover_gecko_profiles();
        self.profiles = list_profiles().unwrap_or_default();
    }

    fn save_current_config(&mut self) {
        match self.config.save(&self.active_config_path) {
            Ok(()) => {
                // Also sync to tweaks.toml when editing a named profile
                if self.active_config_path != Path::new(DEFAULT_CONFIG_PATH) {
                    let _ = self.config.save(Path::new(DEFAULT_CONFIG_PATH));
                }
                self.dirty = false;
                self.log(format!("Saved configuration to '{}'.", self.active_config_path.display()));
            }
            Err(e) => self.log(format!("Error saving config: {}", e)),
        }
    }

    fn switch_profile(&mut self, name: &str) {
        if name == "default (tweaks.toml)" {
            let p = PathBuf::from(DEFAULT_CONFIG_PATH);
            match Config::load(&p) {
                Ok(c) => {
                    self.config = c;
                    self.active_config_path = p;
                    self.selected_profile = name.to_string();
                    self.dirty = false;
                    self.refresh_status();
                    self.log("Switched to tweaks.toml.");
                }
                Err(e) => self.log(format!("Error loading tweaks.toml: {}", e)),
            }
            return;
        }
        let p = profile_path(name);
        match Config::load(&p) {
            Ok(c) => {
                let _ = set_active_profile(name);
                self.config = c;
                self.active_config_path = p;
                self.selected_profile = name.to_string();
                self.dirty = false;
                self.refresh_status();
                self.log(format!("Activated profile '{}'.", name));
            }
            Err(e) => self.log(format!("Error loading profile '{}': {}", name, e)),
        }
    }

    fn create_profile(&mut self) {
        let name = self.new_profile_name.trim().to_string();
        if let Err(e) = validate_profile_name(&name) {
            self.log(format!("Invalid profile name: {}", e));
            return;
        }
        let path = profile_path(&name);
        if path.exists() {
            self.log(format!("Profile '{}' already exists.", name));
            return;
        }
        let cfg_res = if self.new_profile_preset == "current-ui" {
            let mut cloned = self.config.clone();
            cloned.meta.name = name.clone();
            Ok(cloned)
        } else {
            Config::from_preset(&self.new_profile_preset, &name)
        };
        match cfg_res.and_then(|c| c.save(&path)) {
            Ok(()) => {
                self.new_profile_name.clear();
                self.refresh_status();
                self.switch_profile(&name);
                self.log(format!("Created and activated profile '{}'.", name));
            }
            Err(e) => self.log(format!("Failed to create profile: {}", e)),
        }
    }

    fn apply_all(&mut self) {
        self.save_current_config();

        match tweaks::apply_all(&self.config.tweaks, false) {
            Ok((changed, reboot)) => {
                self.log(format!(
                    "Tweaks reconciled ({} changed).{}",
                    changed,
                    if reboot { " Reboot required for kernel/DWM changes." } else { "" }
                ));
            }
            Err(e) => self.log(format!("Tweaks error: {}", e)),
        }

        if self.config.fonts.enabled {
            match fonts::apply_fonts(&self.config.fonts, false) {
                Ok(n) => self.log(format!(
                    "Patched and installed {} font style(s). Reboot/sign-out to apply.",
                    n
                )),
                Err(e) => self.log(format!("Font patch error: {}", e)),
            }
        }

        if self.config.browsers.enabled {
            match browsers::apply_browsers(&self.config.browsers, false) {
                Ok(()) => self.log("Applied browser font overrides."),
                Err(e) => self.log(format!("Browser override error: {}", e)),
            }
        }

        self.refresh_status();
    }

    fn restore_all(&mut self) {
        match tweaks::restore_from_snapshot() {
            Ok(_) => self.log("Restored all 14 system tweaks from pre-change snapshot."),
            Err(e) => self.log(format!("Tweaks restore note: {}", e)),
        }
        match fonts::restore_fonts() {
            Ok(()) => self.log("Restored Windows 11 font registry mappings."),
            Err(e) => self.log(format!("Font restore error: {}", e)),
        }
        match browsers::restore_browsers(Some(&self.config.browsers.chromium_extension_dir)) {
            Ok(n) => self.log(format!("Cleaned {} browser override target(s).", n)),
            Err(e) => self.log(format!("Browser restore error: {}", e)),
        }
        self.refresh_status();
    }

    fn pick_font_file(&mut self) -> Option<String> {
        let picked = rfd::FileDialog::new()
            .set_title("Select TrueType / OpenType Font (.ttf / .otf)")
            .add_filter("Fonts", &["ttf", "otf"])
            .pick_file()?;

        // Copy uploaded font into local `fonts/` directory so profiles stay portable
        let local_fonts_dir = Path::new("fonts");
        if fs::create_dir_all(local_fonts_dir).is_ok() {
            if let Some(fname) = picked.file_name() {
                let dest = local_fonts_dir.join(fname);
                if dest != picked {
                    if let Err(e) = fs::copy(&picked, &dest) {
                        self.log(format!(
                            "Using original path (could not copy to fonts/: {}).",
                            e
                        ));
                        return Some(picked.to_string_lossy().to_string());
                    }
                }
                let rel = format!("fonts/{}", fname.to_string_lossy());
                self.log(format!("Imported font -> {}", rel));
                return Some(rel);
            }
        }
        Some(picked.to_string_lossy().to_string())
    }
}

/// Custom clickable iOS/Windows 11 style pill toggle switch.
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let desired_size = ui.spacing().interact_size.y * egui::vec2(2.0, 1.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, "")
    });

    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let visuals = ui.style().interact_selectable(&response, *on);
        let rect = rect.expand(visuals.expansion);
        let radius = 0.5 * rect.height();
        let fill = if *on {
            egui::Color32::from_rgb(37, 99, 235)
        } else {
            egui::Color32::from_rgb(55, 65, 81)
        };
        ui.painter()
            .rect(rect, radius, fill, egui::Stroke::new(1.0, egui::Color32::from_rgb(100, 116, 139)));
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = egui::pos2(circle_x, rect.center().y);
        ui.painter()
            .circle(center, 0.72 * radius, egui::Color32::WHITE, egui::Stroke::NONE);
    }
    response
}

impl eframe::App for TweakerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Top header & profile toolbar
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("win_tweaker");
                ui.label(
                    egui::RichText::new("v0.3.0 · 9800X3D + RTX 4080 Super · 0% background overhead")
                        .color(egui::Color32::from_rgb(148, 163, 184))
                        .size(12.5),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(
                            egui::RichText::new("Restore Pre-Change")
                                .color(egui::Color32::from_rgb(248, 113, 113)),
                        )
                        .clicked()
                    {
                        self.restore_all();
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Apply All")
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(egui::Color32::from_rgb(37, 99, 235)),
                        )
                        .clicked()
                    {
                        self.apply_all();
                    }
                    if ui.button("Refresh").clicked() {
                        self.refresh_status();
                        self.log("Refreshed live Windows status.");
                    }
                    if ui
                        .button(if self.dirty { "Save *" } else { "Save" })
                        .clicked()
                    {
                        self.save_current_config();
                    }
                });
            });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // Profile selector + inline profile creator
            ui.horizontal(|ui| {
                ui.label("Profile:");
                let mut chosen = self.selected_profile.clone();
                egui::ComboBox::from_label("")
                    .selected_text(&chosen)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut chosen,
                            "default (tweaks.toml)".to_string(),
                            "default (tweaks.toml)",
                        );
                        for p in &self.profiles {
                            ui.selectable_value(&mut chosen, p.clone(), p);
                        }
                    });
                if chosen != self.selected_profile {
                    self.switch_profile(&chosen);
                }

                ui.separator();
                ui.label("New:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_profile_name)
                        .desired_width(120.0)
                        .hint_text("profile-name"),
                );
                egui::ComboBox::from_id_salt("preset_pick")
                    .selected_text(&self.new_profile_preset)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.new_profile_preset,
                            "9800x3d-gaming".to_string(),
                            "9800x3d-gaming",
                        );
                        ui.selectable_value(
                            &mut self.new_profile_preset,
                            "security-safe".to_string(),
                            "security-safe",
                        );
                        ui.selectable_value(
                            &mut self.new_profile_preset,
                            "stock".to_string(),
                            "stock",
                        );
                        ui.selectable_value(
                            &mut self.new_profile_preset,
                            "current-ui".to_string(),
                            "clone current",
                        );
                    });
                if ui.button("+ Create").clicked() {
                    self.create_profile();
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, ActiveTab::Tweaks, "System Tweaks (14)");
                ui.selectable_value(&mut self.tab, ActiveTab::Fonts, "System Fonts (.ttf/.otf)");
                ui.selectable_value(&mut self.tab, ActiveTab::Browsers, "Browser Overrides");
            });
            ui.add_space(4.0);
        });

        // Bottom status & activity log
        egui::TopBottomPanel::bottom("log_panel")
            .resizable(true)
            .default_height(110.0)
            .show(ctx, |ui| {
                let drifted = self
                    .statuses
                    .iter()
                    .filter(|s| s.state_label() == "DRIFT")
                    .count();
                let has_sys_bak = Path::new(PRECHANGE_SNAPSHOT_FILE).exists();
                let has_font_bak = Path::new(FONT_BACKUP_FILE).exists();

                ui.horizontal(|ui| {
                    ui.strong(format!("Drift: {}", drifted));
                    ui.separator();
                    ui.label(format!(
                        "Pre-change snapshot: {}",
                        if has_sys_bak { "Saved" } else { "Captured on first Apply" }
                    ));
                    ui.separator();
                    ui.label(format!(
                        "Font backup: {}",
                        if has_font_bak { "Saved" } else { "Captured on first Font Apply" }
                    ));
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.log_lines {
                            ui.monospace(line);
                        }
                    });
            });

        // Main central workspace
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                ActiveTab::Tweaks => self.render_tweaks_tab(ui),
                ActiveTab::Fonts => self.render_fonts_tab(ui),
                ActiveTab::Browsers => self.render_browsers_tab(ui),
            });
        });
    }
}

impl TweakerApp {
    fn render_tweaks_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Quick presets:");
            if ui.button("9800X3D Gaming (All 14)").clicked() {
                self.config.tweaks = TweaksConfig::gaming_9800x3d();
                self.dirty = true;
                self.refresh_status();
            }
            if ui.button("Security Safe (Keep VBS)").clicked() {
                self.config.tweaks = TweaksConfig::security_safe();
                self.dirty = true;
                self.refresh_status();
            }
            if ui.button("Windows Stock Defaults").clicked() {
                self.config.tweaks = TweaksConfig::stock_windows();
                self.dirty = true;
                self.refresh_status();
            }
        });
        ui.add_space(8.0);

        let mut changed_any = false;
        for st in &self.statuses {
            ui.horizontal(|ui| {
                let mut managed = self.config.tweaks.get_toggle(st.id).is_some();
                let mut enabled = self.config.tweaks.get_toggle(st.id).unwrap_or(false);

                if toggle_switch(ui, &mut enabled).changed() {
                    self.config.tweaks.set_toggle(st.id, Some(enabled));
                    changed_any = true;
                }

                // Status badge
                let (badge_text, badge_color) = match st.state_label() {
                    "OK" => ("OK", egui::Color32::from_rgb(34, 197, 94)),
                    "DRIFT" => ("DRIFT", egui::Color32::from_rgb(245, 158, 11)),
                    "SKIPPED" => ("SKIP", egui::Color32::from_rgb(148, 163, 184)),
                    _ => ("N/A", egui::Color32::from_rgb(148, 163, 184)),
                };
                ui.add_sized(
                    [50.0, 20.0],
                    egui::Label::new(
                        egui::RichText::new(badge_text)
                            .monospace()
                            .strong()
                            .color(badge_color),
                    ),
                );

                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.strong(st.name);
                        if st.requires_reboot {
                            ui.label(
                                egui::RichText::new("[Reboot]")
                                    .size(11.5)
                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                            );
                        }
                    });
                    ui.label(
                        egui::RichText::new(format!(
                            "Live: {}   |   Desired: {}",
                            st.current_detail, st.desired_detail
                        ))
                        .monospace()
                        .size(11.5)
                        .color(egui::Color32::from_rgb(148, 163, 184)),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.checkbox(&mut managed, "Manage").changed() {
                        if managed {
                            self.config.tweaks.set_toggle(st.id, Some(enabled));
                        } else {
                            self.config.tweaks.set_toggle(st.id, None);
                        }
                        changed_any = true;
                    }
                });
            });
            ui.separator();
        }

        if changed_any {
            self.dirty = true;
            self.statuses = tweaks::get_all_status(&self.config.tweaks);
        }
    }

    fn render_fonts_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if toggle_switch(ui, &mut self.config.fonts.enabled).changed() {
                self.dirty = true;
            }
            ui.strong("Enable System-Wide SFNT Font Replacement (Segoe UI + Segoe UI Variable)");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Restore Default Fonts Only").clicked() {
                    match fonts::restore_fonts() {
                        Ok(()) => self.log("Restored Windows 11 Segoe UI & Segoe UI Variable defaults."),
                        Err(e) => self.log(format!("Font restore error: {}", e)),
                    }
                }
            });
        });

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label("Font display name:");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.config.fonts.display_name)
                        .desired_width(200.0),
                )
                .changed()
            {
                self.dirty = true;
            }
            if ui
                .button("Upload Single Font (.ttf/.otf) for Regular + Variable")
                .clicked()
            {
                if let Some(path) = self.pick_font_file() {
                    self.config.fonts.regular = path.clone();
                    self.config.fonts.variable = Some(path);
                    self.config.fonts.enabled = true;
                    self.dirty = true;
                }
            }
        });

        ui.add_space(12.0);
        ui.strong("Font Style Slots (copies uploaded files into ./fonts/ automatically)");
        ui.label(
            egui::RichText::new(
                "Non-destructive SFNT patcher preserves all Variable Font (fvar/STAT) nameID >= 256 records.",
            )
            .size(12.0)
            .color(egui::Color32::from_rgb(148, 163, 184)),
        );
        ui.add_space(6.0);

        // Regular (required)
        ui.horizontal(|ui| {
            ui.add_sized([155.0, 20.0], egui::Label::new("Regular (Segoe UI):"));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.config.fonts.regular)
                        .desired_width(420.0),
                )
                .changed()
            {
                self.dirty = true;
            }
            if ui.button("Browse...").clicked() {
                if let Some(p) = self.pick_font_file() {
                    self.config.fonts.regular = p;
                    self.dirty = true;
                }
            }
        });

        // Optional slots
        let mut opt_slots: [(&str, Option<String>); 7] = [
            ("Variable (SegUIVar):", self.config.fonts.variable.clone()),
            ("Bold:", self.config.fonts.bold.clone()),
            ("Italic:", self.config.fonts.italic.clone()),
            ("Bold Italic:", self.config.fonts.bold_italic.clone()),
            ("Semibold:", self.config.fonts.semibold.clone()),
            ("Light:", self.config.fonts.light.clone()),
            ("Semilight:", self.config.fonts.semilight.clone()),
        ];

        for (idx, (label, val_opt)) in opt_slots.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add_sized([155.0, 20.0], egui::Label::new(*label));
                let mut text = val_opt.clone().unwrap_or_default();
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .desired_width(420.0)
                        .hint_text("(falls back to Regular)"),
                );
                if resp.changed() {
                    *val_opt = if text.trim().is_empty() {
                        None
                    } else {
                        Some(text)
                    };
                    self.dirty = true;
                }
                if ui.button("Browse...").clicked() {
                    if let Some(p) = self.pick_font_file() {
                        *val_opt = Some(p);
                        self.dirty = true;
                    }
                }
                if val_opt.is_some() && ui.button("Clear").clicked() {
                    *val_opt = None;
                    self.dirty = true;
                }
            });
            match idx {
                0 => self.config.fonts.variable = val_opt.clone(),
                1 => self.config.fonts.bold = val_opt.clone(),
                2 => self.config.fonts.italic = val_opt.clone(),
                3 => self.config.fonts.bold_italic = val_opt.clone(),
                4 => self.config.fonts.semibold = val_opt.clone(),
                5 => self.config.fonts.light = val_opt.clone(),
                6 => self.config.fonts.semilight = val_opt.clone(),
                _ => {}
            }
        }

        ui.add_space(12.0);
        ui.strong("Legacy Fallback Families (FontSubstitutes)");
        ui.horizontal(|ui| {
            for family in ["Arial", "Tahoma", "Verdana", "Times New Roman"] {
                let mut checked = self
                    .config
                    .fonts
                    .replace_fallbacks
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(family));
                if ui.checkbox(&mut checked, family).changed() {
                    if checked {
                        self.config.fonts.replace_fallbacks.push(family.to_string());
                    } else {
                        self.config
                            .fonts
                            .replace_fallbacks
                            .retain(|f| !f.eq_ignore_ascii_case(family));
                    }
                    self.dirty = true;
                }
            }
        });
    }

    fn render_browsers_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if toggle_switch(ui, &mut self.config.browsers.enabled).changed() {
                self.dirty = true;
            }
            ui.strong("Enable Browser Font Overrides");
        });

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_sized([150.0, 20.0], egui::Label::new("UI / Web Font Family:"));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.config.browsers.font_family)
                        .desired_width(240.0),
                )
                .changed()
            {
                self.dirty = true;
            }
            if ui.button("Copy from System Font").clicked() {
                self.config.browsers.font_family = self.config.fonts.display_name.clone();
                self.dirty = true;
            }
        });

        ui.horizontal(|ui| {
            ui.add_sized([150.0, 20.0], egui::Label::new("Monospace Family:"));
            let mut mono = self
                .config
                .browsers
                .monospace_family
                .clone()
                .unwrap_or_default();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut mono)
                        .desired_width(240.0)
                        .hint_text("JetBrains Mono"),
                )
                .changed()
            {
                self.config.browsers.monospace_family = if mono.trim().is_empty() {
                    None
                } else {
                    Some(mono)
                };
                self.dirty = true;
            }
        });

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            if toggle_switch(ui, &mut self.config.browsers.patch_gecko_browsers).changed() {
                self.dirty = true;
            }
            ui.strong("Patch Firefox / Zen / Floorp / LibreWolf (native user.js)");
        });
        if self.gecko_profiles.is_empty() {
            ui.label(
                egui::RichText::new("No Gecko browser profiles detected under %APPDATA%.")
                    .color(egui::Color32::from_rgb(148, 163, 184)),
            );
        } else {
            for p in &self.gecko_profiles {
                ui.monospace(format!("  [{}] {}", p.browser, p.path.display()));
            }
        }

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if toggle_switch(ui, &mut self.config.browsers.generate_chromium_extension).changed() {
                self.dirty = true;
            }
            ui.strong("Generate Zero-JS Manifest V3 Chromium Extension (manifest.json + override.css)");
        });
        ui.horizontal(|ui| {
            ui.add_sized([150.0, 20.0], egui::Label::new("Extension output dir:"));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.config.browsers.chromium_extension_dir)
                        .desired_width(280.0),
                )
                .changed()
            {
                self.dirty = true;
            }
        });
    }
}
