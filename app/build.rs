use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=dory.ico");
    let out = std::env::var("OUT_DIR").unwrap();
    let built = Command::new("bun").args(["build", "ui/app.ts", "--minify", "--target=browser", "--outfile"]).arg(format!("{out}/app.js")).status();
    assert!(built.is_ok_and(|s| s.success()), "bun is needed to build ui/app.ts (https://bun.sh)");
    winresource::WindowsResource::new().set_icon("dory.ico").set("ProductName", "Dory").set("FileDescription", "Dory").compile().unwrap();
}
