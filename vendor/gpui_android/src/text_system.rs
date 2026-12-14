//! Text shaping and rasterization for Android.
//!
//! `gpui_wgpu` ships `CosmicTextSystem`, which implements GPUI's
//! `PlatformTextSystem` on top of cosmic-text/swash and has no Fontconfig
//! dependency (the Linux backend only enables its optional `font-kit` feature
//! for font discovery). On Android there is no Fontconfig and no font
//! directory configured for cosmic-text's `FontSystem::new`, so this module
//! starts from an empty font database and loads `/system/fonts` explicitly.
//!
//! Loading from the filesystem rather than through the JVM keeps startup off
//! the JNI path and works for the fonts the platform guarantees. The runtime
//! agent can later add app-bundled fonts (for example a monospace font from
//! `assets/`) through `PlatformTextSystem::add_fonts`.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::PlatformTextSystem;
use gpui_wgpu::CosmicTextSystem;
use log::{info, warn};

/// Fallback family substituted for GPUI's `.SystemUIFont`.
///
/// Roboto is present on every Android release since 4.x; the loader adds every
/// font it can read, so a device customising the system font still resolves a
/// reasonable face and this value is only the preferred first choice.
pub(crate) const SYSTEM_FONT_FALLBACK: &str = "Roboto";

/// Do not load more than this much font data at startup. Android system font
/// directories are typically 15-40 MiB including all fallbacks and emoji.
const MAX_FONT_BYTES: u64 = 160 * 1024 * 1024;

/// Individual files larger than this are skipped (vendor variable fonts can be
/// huge and are unlikely to be needed).
const MAX_SINGLE_FONT_BYTES: u64 = 40 * 1024 * 1024;

const FONT_DIRECTORIES: &[&str] = &[
    "/system/fonts",
    "/system/product/fonts",
    "/product/fonts",
    "/vendor/fonts",
];

pub(crate) fn new_text_system() -> Arc<dyn PlatformTextSystem> {
    let system = CosmicTextSystem::new_without_system_fonts(SYSTEM_FONT_FALLBACK);
    let fonts = load_system_fonts();
    if fonts.is_empty() {
        warn!(
            "gpui_android: no system fonts loaded from {:?}; text will fall back to the \
             last-resort face",
            FONT_DIRECTORIES
        );
    } else {
        let count = fonts.len();
        if let Err(error) = system.add_fonts(fonts.into_iter().map(Cow::Owned).collect()) {
            warn!("gpui_android: failed to add system fonts: {error:#}");
        } else {
            info!("gpui_android: loaded {count} system font files");
        }
    }
    Arc::new(system)
}

/// Reads every readable `.ttf`/`.otf`/`.ttc` under the Android system font
/// directories, ordered so common UI families and emoji come first.
fn load_system_fonts() -> Vec<Vec<u8>> {
    let mut paths = Vec::new();
    for directory in FONT_DIRECTORIES {
        collect_font_paths(Path::new(directory), &mut paths);
    }

    // Stable, preference-ordered load so the fallback chain is deterministic.
    paths.sort_by_key(|path| {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let rank = if name.starts_with("roboto") {
            0
        } else if name.starts_with("notosans") {
            1
        } else if name.contains("emoji") {
            2
        } else if name.starts_with("droidsans") || name.contains("mono") {
            3
        } else {
            4
        };
        (rank, name)
    });

    let mut fonts = Vec::new();
    let mut total_bytes = 0u64;
    for path in paths {
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > MAX_SINGLE_FONT_BYTES {
            continue;
        }
        if total_bytes + metadata.len() > MAX_FONT_BYTES {
            warn!(
                "gpui_android: font budget reached, skipping {:?} and the rest",
                path
            );
            break;
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                total_bytes += bytes.len() as u64;
                fonts.push(bytes);
            }
            Err(error) => {
                // Some font files are unreadable even for the shell user (for
                // example unused regional fallbacks); that is not fatal.
                log::debug!("gpui_android: could not read {:?}: {error}", path);
            }
        }
    }
    fonts
}

fn collect_font_paths(directory: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        if extension.eq_ignore_ascii_case("ttf")
            || extension.eq_ignore_ascii_case("otf")
            || extension.eq_ignore_ascii_case("ttc")
            || extension.eq_ignore_ascii_case("otc")
        {
            out.push(path);
        }
    }
}
