// Hide the console window for the GUI build on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args
        .iter()
        .any(|a| a == "--cli" || a == "--nogui" || a == "--headless")
    {
        #[cfg(windows)]
        basalt::cli::attach_console();
        std::process::exit(basalt::cli::run(args));
    }
    let verbose = args.iter().any(|a| a == "-v" || a == "--verbose");
    basalt::logging::init(cfg!(debug_assertions), verbose);
    let data_dir = basalt::arg_value(&args, "--data-dir").map(std::path::PathBuf::from);
    let (store, bots) = match basalt::bootstrap(data_dir) {
        Ok(v) => v,
        Err(e) => {
            basalt::ui::fatal_error(&format!("Basalt couldn't start:\n\n{e:#}"));
            std::process::exit(1);
        }
    };
    if let Err(e) = basalt::ui::run(store.clone(), bots.clone()) {
        basalt::ui::fatal_error(&format!(
            "The window couldn't be created:\n\n{e}\n\nTry updating your graphics drivers, or use basalt-cli.exe for headless mode."
        ));
    }
    basalt::maintenance::stop();
    bots.remove_all();
    store.save_if_dirty();
}
