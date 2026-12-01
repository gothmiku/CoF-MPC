#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

fn main() {
    if std::env::args().any(|argument| argument == "--export-bindings") {
        match gs_app_lib::export_bindings() {
            Ok(()) => println!("wrote crates/gs-app/ui/src/lib/bindings.ts"),
            Err(error) => {
                eprintln!("could not export the bindings: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    gs_app_lib::run();
}
