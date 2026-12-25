// SPDX-License-Identifier: MIT

use snapx_core::clipboard::{copy_png_persistent, serve_clipboard_png};
use snapx_core::export::{encode_png_rgba, save_png_to_dir};
use snapx_core::lock::InstanceLock;
use snapx_core::ui_x11::run_native_overlay;
use snapx_core::x11_capture::capture_screen;
use std::env;
use std::fs;
use std::path::Path;
use std::process;

fn print_usage() {
    eprintln!(
        "SnapX - Capturador de pantalla y anotacion ultrarrapida (nativo Rust + X11 MIT-SHM)\n\
         \n\
         Uso:\n\
           snapx                         Captura interactiva (region por defecto)\n\
           snapx --mode region|window|fullscreen\n\
           snapx --copy-fullscreen       Captura pantalla completa directo al portapapeles\n\
           snapx --save-fullscreen       Captura pantalla completa y guarda en ~/Pictures/Screenshots\n\
           snapx --headless-test <out>   Captura X11 a PNG e imprime diagnostico JSON\n\
           snapx --help                  Muestra esta ayuda"
    );
}

fn run_clipboard_daemon(payload_path: &Path, ready_fd: Option<i32>) -> Result<(), String> {
    let png_bytes = fs::read(payload_path).map_err(|e| {
        format!(
            "Failed reading clipboard payload {}: {e}",
            payload_path.display()
        )
    })?;
    let _ = fs::remove_file(payload_path);
    serve_clipboard_png(png_bytes, ready_fd)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    // Fast path: internal detached clipboard daemon
    if let Some(pos) = args.iter().position(|a| a == "--clipboard-daemon") {
        let Some(payload) = args.get(pos + 1) else {
            eprintln!("snapx: missing payload path for --clipboard-daemon");
            process::exit(2);
        };
        let ready_fd = args
            .iter()
            .position(|a| a == "--ready-fd")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse::<i32>().ok());
        if let Err(e) = run_clipboard_daemon(Path::new(payload), ready_fd) {
            eprintln!("snapx clipboard daemon error: {e}");
            process::exit(1);
        }
        return;
    }

    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return;
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("snapx {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    // Headless E2E verification mode
    if let Some(pos) = args.iter().position(|a| a == "--headless-test") {
        let Some(out_path) = args.get(pos + 1) else {
            eprintln!("snapx: missing output path for --headless-test");
            process::exit(2);
        };
        match capture_screen("region") {
            Ok(cap) => match encode_png_rgba(&cap.rgba, cap.meta.width, cap.meta.height) {
                Ok(png) => {
                    if let Err(e) = fs::write(out_path, &png) {
                        eprintln!("Failed writing {out_path}: {e}");
                        process::exit(1);
                    }
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&cap.meta).unwrap_or_default()
                    );
                }
                Err(e) => {
                    eprintln!("PNG encode failed: {e}");
                    process::exit(1);
                }
            },
            Err(e) => {
                eprintln!("Capture failed: {e}");
                process::exit(1);
            }
        }
        return;
    }

    // Direct CLI fullscreen copy / save
    if args.iter().any(|a| a == "--copy-fullscreen") {
        match capture_screen("fullscreen")
            .and_then(|c| encode_png_rgba(&c.rgba, c.meta.width, c.meta.height))
            .and_then(|png| copy_png_persistent(&png, None))
        {
            Ok(()) => return,
            Err(e) => {
                eprintln!("snapx error: {e}");
                process::exit(1);
            }
        }
    }

    if args.iter().any(|a| a == "--save-fullscreen") {
        match capture_screen("fullscreen")
            .and_then(|c| encode_png_rgba(&c.rgba, c.meta.width, c.meta.height))
            .and_then(|png| save_png_to_dir(&png, None))
        {
            Ok(p) => {
                println!("{}", p.display());
                return;
            }
            Err(e) => {
                eprintln!("snapx error: {e}");
                process::exit(1);
            }
        }
    }

    // Interactive mode: enforce single instance so double hotkey press never opens 2 overlays
    let _lock = match InstanceLock::try_acquire() {
        Ok(Some(lock)) => lock,
        Ok(None) => return,
        Err(e) => {
            eprintln!("snapx lock error: {e}");
            process::exit(1);
        }
    };

    let initial_mode = args
        .iter()
        .position(|a| a == "--mode")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.as_str())
        .unwrap_or("region");

    // 100% pure native machine-code X11 MIT-SHM overlay — zero Flutter/GTK/GL bloat!
    if let Err(e) = run_native_overlay(initial_mode) {
        eprintln!("snapx error: {e}");
        process::exit(1);
    }
}
