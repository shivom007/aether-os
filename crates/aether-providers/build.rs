//! Build script tracking compile-time OAuth app credential environment variables.

fn main() {
    for key in [
        "AETHER_GOOGLE_CLIENT_ID",
        "AETHER_GOOGLE_CLIENT_SECRET",
        "AETHER_DROPBOX_CLIENT_ID",
        "AETHER_DROPBOX_CLIENT_SECRET",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
}
