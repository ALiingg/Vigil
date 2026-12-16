use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/vigil.rc");
    println!("cargo:rerun-if-changed=assets/vigil.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res_obj = out_dir.join("vigil_res.o");

    let status = Command::new("windres")
        .args([
            "-I",
            "assets",
            "-i",
            "assets/vigil.rc",
            "-O",
            "coff",
            "-o",
            res_obj.to_str().expect("res_obj"),
        ])
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", res_obj.display());
        }
        Ok(s) => {
            println!("cargo:warning=windres exited with status {s}; icon will not be embedded");
        }
        Err(e) => {
            println!("cargo:warning=windres not found ({e}); icon will not be embedded");
        }
    }
}
