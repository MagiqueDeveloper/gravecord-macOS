use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=data/en-US.json.zst");
    let compressed = fs::read("data/en-US.json.zst").expect("read data/en-US.json.zst");
    let decoded = zstd::decode_all(&compressed[..]).expect("decompress data/en-US.json.zst");
    let text = std::str::from_utf8(&decoded).expect("data/en-US.json.zst is UTF-8");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("en-US.json");
    fs::write(&out, text.as_bytes()).expect("write OUT_DIR/en-US.json");
}
