//! Keep `pam_metis.so` mapped for the life of the host process.
//!
//! libpam `dlclose`s modules after each transaction; Rust's TLS destructors
//! and the rustls/aws-lc statics must not outlive their code. `nodelete`
//! makes the dynamic loader ignore `dlclose`, which is what other Rust PAM
//! modules do.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,nodelete");
    }
}
