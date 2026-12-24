#![no_main]
use libfuzzer_sys::fuzz_target;
use metis_oidc::mapping::parse_links;
use pam_metis::args::ModuleArgs;
use pam_metis::config;

// The module parses root-owned files and stack-line arguments inside
// greetd/sshd/login: none of them may panic, whatever they contain.
fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = config::parse(text, "okta");
    let _ = parse_links(text);
    let _ = ModuleArgs::parse(text.split_whitespace());
});
