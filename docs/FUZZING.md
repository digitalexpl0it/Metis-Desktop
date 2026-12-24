# Fuzzing Metis parsers (Phase 23 §E)

Hostile-input targets for network-facing and config parsers. **Do not** gate PR
CI on long fuzz runs — run locally or on a nightly job.

## Setup

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
cd metis-os-workspace/fuzz
```

## Targets

| Binary | Input | Code under test |
|--------|-------|-----------------|
| `rudp_ctrl` | framed control bytes | `metis_protocol::try_decode_rudp_frame` |
| `widget_pack` | UTF-8 JSON | `WidgetExtNode` + `validate_widget_layout` |
| `icon_bytes` | raw bytes | `metis_remote::validate_icon_bytes` (avatar upload) |
| `shm_ring` | ring heads + data bytes + descriptors | `metis_protocol::shm_ring::RingReader::read_into` (hostile encode worker; Metis Remote) |
| `auth_prompt` | UTF-8 text after the `METIS-AUTH/1 ` prefix | `metis_protocol::auth_prompt::decode` (+ re-encode round trip) and `AuthAnswer::parse` (hostile PAM module / greeter answers) |
| `pam_metis_config` | UTF-8 text | `pam_metis::config::parse` (`auth.json`), `metis_oidc::mapping::parse_links` (`users.json`) and `ModuleArgs::parse` (PAM stack arguments): root-read inputs inside greetd / sshd / login must never panic |

```bash
cargo +nightly fuzz run rudp_ctrl
cargo +nightly fuzz run widget_pack
cargo +nightly fuzz run icon_bytes
cargo +nightly fuzz run shm_ring
cargo +nightly fuzz run auth_prompt
cargo +nightly fuzz run pam_metis_config
```

Corpus directories are created under `fuzz/corpus/<target>/`. The fuzz package is
**not** a member of the main Cargo workspace so normal `cargo test` /
`cargo clippy --workspace` stay free of `libfuzzer-sys` / nightly requirements.
