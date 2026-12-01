fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = args.first() {
        if first == "export" {
            if let Err(error) = credvault_lib::bridge::run_cli_export(&args[1..]) {
                eprintln!("credvault export: {error}");
                std::process::exit(1);
            }
            return;
        }
        if first == "--help" || first == "-h" {
            credvault_lib::bridge::print_help();
            return;
        }
        if first == "--version" {
            println!("credvault {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        if first == "import" {
            eprintln!(
                "credvault: unknown command 'import'; use `credvault export \
                 --entry TITLE` and pipe the output"
            );
            std::process::exit(1);
        }
    }
    credvault_lib::run();
}
