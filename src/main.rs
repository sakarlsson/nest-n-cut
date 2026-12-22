mod api;
mod app;
mod cut_data;
mod gcode;
mod gcode_panel;
mod geometry;
mod import;
mod inbox;
mod nesting;
mod settings;
#[cfg(target_os = "linux")]
mod spacemouse;
mod study;
mod task_panel;
mod toolpath;
mod toolpath_panel;
mod viewport;

use std::path::PathBuf;

use eframe::egui;

const USAGE: &str = "Usage: nest-n-cut [--port PORT] [--inbox DIRECTORY] [FILE.dxf ...]";
const APP_ID: &str = "io.github.sakarlsson.NestAndCut";

fn invalid_usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn main() -> eframe::Result {
    let mut paths = Vec::new();
    let mut port = 8766;
    let mut inbox = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--port") => {
                port = args
                    .next()
                    .and_then(|value| value.to_str()?.parse().ok())
                    .unwrap_or_else(|| invalid_usage());
            }
            Some("--inbox") => {
                inbox = Some(
                    args.next()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| invalid_usage()),
                );
            }
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some("--") => {
                paths.extend(args.map(PathBuf::from));
                break;
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../assets/io.github.sakarlsson.NestAndCut.png"
    ))
    .expect("embedded app icon is a valid PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Nest & Cut")
            .with_app_id(APP_ID)
            .with_icon(icon)
            .with_inner_size([1250.0, 820.0])
            .with_min_inner_size([880.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Nest & Cut",
        options,
        Box::new(move |context| {
            Ok(Box::new(app::App::new(
                &context.egui_ctx,
                port,
                paths,
                inbox,
            )))
        }),
    )
}
