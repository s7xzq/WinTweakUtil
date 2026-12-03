# `win_tweaker` (v0.2.0)

Zero-overhead, data-driven Windows 11 personal tweaking and zero-copy SFNT font utility in Rust, tuned for **AMD Ryzen 7 9800X3D + NVIDIA RTX 4080 Super + 32GB RAM**.

## Architecture (v0.2.0 — Production Ideal)

- **0% Background Overhead:** Strictly a one-shot CLI binary with embedded UAC `requireAdministrator` manifest. No services, daemons, hooks, or GUI frameworks.
- **Minimal Dependencies:** Only `serde`, `toml`, `windows-sys`, and `winreg` (no `serde_json`, no `clap`, no `powercfg.exe` spawning).
- **Single-Source-of-Truth `TweakSpec` Catalog:** All 14 proven tweaks are declared once in `src/tweaks.rs` (`CATALOG`), automatically driving `status`, `apply`, pristine pre-change snapshot capture (`backups/prechange_state.toml`), and exact rollback.
- **Instant Zero-Reboot UI Apply:** Calls `user32.dll` (`SystemParametersInfoW` with `SPI_SETMOUSE` / `SPI_SETMENUSHOWDELAY`) so mouse acceleration and menu delay take effect immediately.
- **Zero-Copy SFNT Patcher + `Segoe UI Variable`:** Reuses untouched table checksums (`O(numTables)` whole-file checksum) and slices untouched glyph tables zero-copy while patching both legacy `Segoe UI` and Windows 11 `Segoe UI Variable` (`SegUIVar.ttf`), preserving all `nameID >= 256` Variable Font axes.

## Build with GitHub Actions

`.github/workflows/build.yml` runs `cargo test --verbose` and builds `win_tweaker.exe` (`x86_64-pc-windows-msvc`) on `windows-latest` on every push, PR, `v*` tag, or manual **Actions -> Run workflow** trigger.

> **Tip if uploading via GitHub's web UI:** GitHub's web uploader skips dot-folders like `.github/`. Create `.github/workflows/build.yml` directly via **Add file -> Create new file** in GitHub if you aren't pushing with `git`.

## Usage

```powershell
.\win_tweaker.exe init
.\win_tweaker.exe status
.\win_tweaker.exe apply --dry-run
.\win_tweaker.exe apply
.\win_tweaker.exe restore          # Full pre-change rollback (--tweaks / --fonts / --browsers)

# Profiles
.\win_tweaker.exe profile create competitive --from 9800x3d-gaming
.\win_tweaker.exe profile create work --from security-safe
.\win_tweaker.exe profile list
.\win_tweaker.exe profile use work
.\win_tweaker.exe apply --profile competitive
```
