use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=GREETING");
    let greeting = env::var("GREETING").unwrap_or_else(|_| "default".into());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("greeting.txt");
    fs::write(out, greeting).unwrap();
}
