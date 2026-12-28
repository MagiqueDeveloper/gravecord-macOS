use anyhow::{Context, Result, ensure};
use gpui::{RenderGlyphParams, font, point, px};
use std::process::ExitCode;

pub(crate) fn run() -> ExitCode {
    match check() {
        Ok(()) => {
            println!("macOS bundle resources and native text rendering verified");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("macOS bundle check failed: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn check() -> Result<()> {
    let executable = std::env::current_exe()?;
    ensure!(
        executable
            .parent()
            .is_some_and(|path| path.ends_with("Contents/MacOS")),
        "run this check from the packaged macOS app"
    );
    let assets = crate::find_assets().context("bundle resources are missing")?;
    let helper = executable
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("Helpers/gravecord-updater");
    ensure!(
        helper.is_file()
            && std::process::Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict"])
                .arg(&helper)
                .status()?
                .success(),
        "the signed macOS updater helper is missing or invalid"
    );
    ensure!(
        assets.join("icons/apple.svg").is_file()
            && assets
                .join("branding/gravecord/ui/mac_ribbon.svg")
                .is_file(),
        "Mac Ribbon artwork is missing"
    );
    ensure!(
        assets
            .join("branding/gravecord/app/gravecord_256.png")
            .is_file(),
        "bundled app icon is missing"
    );

    let renderer = gpui_platform::current_platform(true).text_system();
    let font_id = renderer.font_id(&font("Helvetica"))?;
    for text in ["שלום", "عربي", "א"] {
        let run = gpui::FontRun {
            len: text.len(),
            font_id,
        };
        let line = renderer.layout_line(text, px(16.), &[run]);
        crate::editor::check_rtl_carets(&line, text)?;
    }
    let glyph_id = renderer
        .glyph_for_char(font_id, 'A')
        .context("Helvetica A has no glyph")?;
    let params = RenderGlyphParams {
        font_id,
        glyph_id,
        font_size: px(16.0),
        subpixel_variant: point(0, 0),
        scale_factor: 2.0,
        is_emoji: false,
        subpixel_rendering: false,
        dilation: 0,
    };
    let bounds = renderer.glyph_raster_bounds(&params)?;
    let (_, pixels) = renderer.rasterize_glyph(&params, bounds)?;
    ensure!(
        pixels.iter().any(|&value| value != 0),
        "the native text renderer produced an empty test glyph"
    );
    Ok(())
}
