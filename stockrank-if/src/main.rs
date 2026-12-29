fn main() {
    if let Err(e) = stockrank_mcp::run() {
        eprintln!("stockrank-mcp: {e}");
        std::process::exit(1);
    }
}
