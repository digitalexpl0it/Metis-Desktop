//! Link FreeRDP shadow server and compile the Metis portal-frame subsystem.

const NATIVE_LIBS: [(&str, &str); 3] = [
    ("freerdp-shadow3", "freerdp3-dev"),
    ("freerdp3", "freerdp3-dev"),
    ("winpr3", "libwinpr3-dev"),
];

fn probe(name: &str, hint: &str, emit_link_flags: bool) -> pkg_config::Library {
    pkg_config::Config::new()
        .atleast_version("3.0")
        .cargo_metadata(emit_link_flags)
        .probe(name)
        .unwrap_or_else(|err| panic!("{name}.pc missing — install {hint}: {err}"))
}

fn main() {
    let freerdp = probe(NATIVE_LIBS[0].0, NATIVE_LIBS[0].1, false);

    let mut build = cc::Build::new();
    build.file("c/metis_shadow.c");
    build.include("c");
    for path in &freerdp.include_paths {
        build.include(path);
    }
    // FreeRDP / WinPR headers mark legacy typedefs and callbacks deprecated on
    // include (NTLM/Kerberos V1, codecs_free, pVerifyCertificate, …). Silence
    // that noise so cargo build isn't flooded — Metis doesn't call those APIs.
    build.flag_if_supported("-Wno-unused-parameter");
    build.flag_if_supported("-Wno-deprecated-declarations");
    build.compile("metis_shadow");

    // Link flags must follow the static archive that needs them: single-pass
    // linkers with --as-needed (e.g. the Nix cc-wrapper) drop libraries listed
    // before their first user.
    for (name, hint) in NATIVE_LIBS {
        probe(name, hint, true);
    }

    println!("cargo:rerun-if-changed=c/metis_shadow.c");
    println!("cargo:rerun-if-changed=c/metis_shadow.h");
}
