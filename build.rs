// rust-embed needs the frontend output folder to exist. Without a frontend
// build the binary still compiles and shows a hint instead of the UI.
fn main() {
    let _ = std::fs::create_dir_all("frontend/dist");
    println!("cargo:rerun-if-changed=frontend/dist");
}
