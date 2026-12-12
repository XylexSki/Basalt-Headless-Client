//! Console version of Basalt (no window). See `basalt-cli --help`.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    std::process::exit(basalt::cli::run(args));
}
