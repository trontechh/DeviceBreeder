fn main() {
    // Vite changes asset names between builds. Track additions as well as edits.
    println!("cargo:rerun-if-changed=../devicebreeder/static/dist");
}
