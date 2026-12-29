fn main() {
    // rust-embed refuses to compile without the folder, which exists only after `npm run build`.
    std::fs::create_dir_all("../web/dist").expect("create ../web/dist");
    println!("cargo:rerun-if-changed=../web/dist");
}
