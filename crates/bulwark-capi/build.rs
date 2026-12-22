// Gives libbulwark.so the SONAME libbulwark.so.<major>, like the C++ build did (VERSION/SOVERSION).
fn main() {
    let major = env!("CARGO_PKG_VERSION_MAJOR");
    println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libbulwark.so.{major}");
}
