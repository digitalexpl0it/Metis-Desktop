#![no_main]
//! Hostile-producer model for the Metis Remote encode ring: arbitrary
//! `reserve` / `commit` heads, arbitrary data bytes and arbitrary descriptors
//! must only ever yield `Ok` (in-bounds copy) or an error — never a crash or
//! an out-of-bounds read.
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;

use libfuzzer_sys::fuzz_target;
use metis_protocol::shm_ring::{
    RING_HEADER_LEN, RING_MIN_DATA, RingReader, RingSlice, create_ring, seal_ring,
};

const DESC_LEN: usize = 12;

fuzz_target!(|data: &[u8]| {
    let Some((&count, rest)) = data.split_first() else {
        return;
    };
    let count = usize::from(count % 8);
    let Some((descs, rest)) = rest.split_at_checked(count * DESC_LEN) else {
        return;
    };
    let Some((heads, payload)) = rest.split_at_checked(16) else {
        return;
    };
    let Ok(fd) = create_ring(RING_MIN_DATA) else {
        return;
    };
    let file = std::fs::File::from(fd.try_clone().expect("dup"));
    // `reserve` (offset 64) and `commit` (offset 128) as the producer left them.
    let _ = file.write_all_at(&heads[..8], 64);
    let _ = file.write_all_at(&heads[8..], 128);
    let _ = file.write_all_at(payload, RING_HEADER_LEN as u64);
    if seal_ring(fd.as_fd()).is_err() {
        return;
    }
    let Ok(reader) = RingReader::from_fd(fd, 1) else {
        return;
    };
    let mut out = Vec::new();
    for d in descs.chunks_exact(DESC_LEN) {
        let pos = u64::from_le_bytes(d[..8].try_into().expect("8 bytes"));
        let len = u32::from_le_bytes(d[8..].try_into().expect("4 bytes"));
        if reader.read_into(RingSlice { pos, len }, &mut out).is_ok() {
            assert_eq!(out.len(), len as usize);
            assert!(out.len() <= RING_MIN_DATA / 2);
        }
    }
});
