//! Gives the exe its icon and name.
fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    winresource::WindowsResource::new().set_icon("icon.ico").set("ProductName", "Anno 117 - Consultant").set("FileDescription", "Anno 117 - Consultant").compile().unwrap();
}
