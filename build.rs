fn main() {
    println!("cargo:rerun-if-changed=ui/main.slint");
    println!("cargo:rerun-if-changed=ui/settings.slint");
    slint_build::compile("ui/main.slint").expect("failed to compile the Slint user interface");
}
