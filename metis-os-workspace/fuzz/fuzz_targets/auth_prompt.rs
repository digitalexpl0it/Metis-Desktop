#![no_main]
use libfuzzer_sys::fuzz_target;
use metis_protocol::auth_prompt::{AuthAnswer, PREFIX, decode, encode};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = AuthAnswer::parse(text);
    let line = format!("{PREFIX}{text}");
    if let Some(Ok(prompt)) = decode(&line) {
        // Decoded prompts are already sanitised: re-encoding must decode to
        // the same value (unless escaping pushed it past the size cap).
        if let Ok(again) = encode(&prompt) {
            assert_eq!(decode(&again), Some(Ok(prompt)));
        }
    }
});
