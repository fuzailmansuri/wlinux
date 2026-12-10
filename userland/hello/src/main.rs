//! Smoke-test guest: prints its arguments and exits with code 3.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("hello from wasm: {}", args.join(" "));
    std::process::exit(3);
}
