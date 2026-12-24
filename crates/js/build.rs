//! Parse only the browser's own bundled scripts at build time. Page scripts
//! always go through the normal evaluator in their own realm.
use std::path::PathBuf;

fn main() {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for name in ["document", "browser_env", "indexeddb", "webcrypto", "svg"] {
        let path = format!("src/bootstrap/{name}.js");
        println!("cargo:rerun-if-changed={path}");
        let source = std::fs::read_to_string(&path).unwrap();
        let bytes = lumen::compile_snapshot(&source).unwrap_or_else(|e| panic!("{path}: {e}"));
        let index = lumen::embedded_index(&bytes).expect("validate embedded script");
        std::fs::write(out.join(format!("{name}.snap")), bytes).unwrap();
        std::fs::write(out.join(format!("{name}.rs")), index).unwrap();
    }
}
