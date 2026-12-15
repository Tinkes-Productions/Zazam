fn main() {
    // The app icon is put into the exe here; without this a changed icon
    // keeps the old one until something else makes this script run again.
    println!("cargo:rerun-if-changed=icons");
    tauri_build::build();
}
