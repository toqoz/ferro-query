use anyhow::{Result, ensure};
use camino::Utf8Path;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        args.len() == 2 || args.len() == 3,
        "usage: whit-query-bindgen LIBRARY OUTPUT_DIRECTORY [CRATE]. Use whit-build to apply uniffi.toml"
    );
    whit_query_bindgen::generate(
        Utf8Path::new(&args[0]),
        Utf8Path::new(&args[1]),
        args.get(2).map(String::as_str),
        &|_| None,
    )
}
