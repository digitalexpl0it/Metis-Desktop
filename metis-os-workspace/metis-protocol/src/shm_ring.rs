//! Shared-memory ring for encoded video access units (Metis Remote).
//!
//! One producer (the isolated encode worker) appends records into a sealed
//! `memfd`; readers (the compositor and `metis-rudp-host`) copy them out by a
//! small descriptor ([`RingSlice`]) that travels over the existing sockets.
//!
//! Positions are absolute byte counts that never wrap (`offset = pos %
//! capacity`), so a reader can tell from the producer's `reserve` head whether
//! the bytes it just copied were overwritten while it copied them (seqlock
//! style: producer publishes `reserve` *before* writing, reader re-checks it
//! *after* copying). Readers never trust anything in the mapping beyond the
//! copied payload, and they size their view from the sealed file length, so a
//! hostile or crashed producer can at worst hand back garbage bitstream.
//!
//! Lifecycle: the compositor [`create_ring`]s the memfd, passes it to the
//! worker (which maps it writable with [`RingWriter::from_fd`]), then
//! [`seal_ring`]s it (no shrink / grow / new writable mappings) before mapping
//! it read-only itself and handing it to `metis-rudp-host`.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering, fence};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// `b"MTSRING1"` little-endian.
pub const RING_MAGIC: u64 = u64::from_le_bytes(*b"MTSRING1");
pub const RING_VERSION: u32 = 1;
/// Header page (magic, version, capacity, `reserve` / `commit` heads).
pub const RING_HEADER_LEN: usize = 4096;
/// Smallest / largest data region the compositor creates.
pub const RING_MIN_DATA: usize = 4 * 1024 * 1024;
pub const RING_MAX_DATA: usize = 32 * 1024 * 1024;
/// Record alignment inside the data region.
const ALIGN: u64 = 64;

const OFF_MAGIC: u64 = 0;
const OFF_VERSION: u64 = 8;
const OFF_CAPACITY: usize = 16;
/// Own cache lines so reader polling does not false-share with the header.
const OFF_RESERVE: usize = 64;
const OFF_COMMIT: usize = 128;

/// Where one access unit lives in a ring: absolute position + length.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingSlice {
    pub pos: u64,
    pub len: u32,
}

#[derive(Debug, Error)]
pub enum RingError {
    #[error("ring io: {0}")]
    Io(#[from] io::Error),
    #[error("ring header invalid: {0}")]
    BadHeader(&'static str),
    /// Record is empty or larger than half the ring (caller sends it inline).
    #[error("record does not fit in the ring")]
    TooLarge,
    /// Descriptor points outside the ring or at bytes never committed.
    #[error("ring slice out of range")]
    Invalid,
    /// Producer lapped the record before / while it was copied.
    #[error("ring record was overwritten before it was read")]
    Overwritten,
}

/// Data-region size for an encoder: about two seconds of bitstream at the
/// configured bitrate, at least one byte per pixel (large keyframes), clamped
/// to [`RING_MIN_DATA`]..=[`RING_MAX_DATA`] and rounded to 64 KiB.
pub fn ring_size_for(bitrate_kbps: u32, width: u32, height: u32) -> usize {
    let per_sec = u64::from(bitrate_kbps).saturating_mul(125);
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    let want = per_sec.saturating_mul(2).max(pixels);
    let clamped = want.clamp(RING_MIN_DATA as u64, RING_MAX_DATA as u64) as usize;
    clamped.div_ceil(64 * 1024) * (64 * 1024)
}

fn valid_capacity(cap: usize) -> bool {
    (RING_MIN_DATA..=RING_MAX_DATA).contains(&cap) && (cap as u64).is_multiple_of(ALIGN)
}

/// Create an unsealed ring memfd with an initialised header.
pub fn create_ring(data_capacity: usize) -> Result<OwnedFd, RingError> {
    if !valid_capacity(data_capacity) {
        return Err(RingError::BadHeader("capacity out of range"));
    }
    // SAFETY: valid NUL-terminated name; flags are plain integers.
    let raw = unsafe {
        libc::memfd_create(
            c"metis-encode-ring".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: memfd_create just returned this fd; we own it.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let file = std::fs::File::from(fd);
    file.set_len((RING_HEADER_LEN + data_capacity) as u64)?;
    file.write_all_at(&RING_MAGIC.to_le_bytes(), OFF_MAGIC)?;
    file.write_all_at(&RING_VERSION.to_le_bytes(), OFF_VERSION)?;
    file.write_all_at(&(data_capacity as u64).to_le_bytes(), OFF_CAPACITY as u64)?;
    Ok(OwnedFd::from(file))
}

/// Seal a ring after the producer mapped it: no shrink (readers would
/// `SIGBUS`), no grow, no new writable mappings, no further seal changes.
pub fn seal_ring(fd: BorrowedFd<'_>) -> Result<(), RingError> {
    let seals =
        libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_FUTURE_WRITE | libc::F_SEAL_SEAL;
    // SAFETY: fcntl on a valid fd with integer arguments.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

/// True when `fd` carries the seals [`seal_ring`] applies.
fn is_sealed(fd: BorrowedFd<'_>) -> Result<bool, RingError> {
    // SAFETY: fcntl on a valid fd.
    let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
    if seals < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let need = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_FUTURE_WRITE;
    Ok(seals & need == need)
}

struct Mapping {
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping is plain shared memory; all cross-thread access goes
// through atomics or whole-buffer copies.
unsafe impl Send for Mapping {}
// SAFETY: see above.
unsafe impl Sync for Mapping {}

impl Mapping {
    fn new(fd: BorrowedFd<'_>, writable: bool) -> Result<(Self, usize), RingError> {
        let file_len = {
            // SAFETY: zeroed stat is a valid out-parameter.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: valid fd and out-pointer.
            if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } < 0 {
                return Err(io::Error::last_os_error().into());
            }
            usize::try_from(st.st_size).map_err(|_| RingError::BadHeader("negative size"))?
        };
        let cap = file_len
            .checked_sub(RING_HEADER_LEN)
            .filter(|c| valid_capacity(*c))
            .ok_or(RingError::BadHeader("file size"))?;
        let prot = if writable {
            libc::PROT_READ | libc::PROT_WRITE
        } else {
            libc::PROT_READ
        };
        // SAFETY: mapping a valid fd for its full length; result checked.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                file_len,
                prot,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error().into());
        }
        let ptr = NonNull::new(ptr as *mut u8).ok_or(RingError::BadHeader("null mapping"))?;
        let map = Self { ptr, len: file_len };
        // Header check (capacity must agree with the sealed file length).
        let mut magic = [0u8; 8];
        let mut version = [0u8; 4];
        let mut capacity = [0u8; 8];
        // SAFETY: header page lies within the mapping.
        unsafe {
            std::ptr::copy_nonoverlapping(map.ptr.as_ptr(), magic.as_mut_ptr(), 8);
            std::ptr::copy_nonoverlapping(map.ptr.as_ptr().add(8), version.as_mut_ptr(), 4);
            std::ptr::copy_nonoverlapping(
                map.ptr.as_ptr().add(OFF_CAPACITY),
                capacity.as_mut_ptr(),
                8,
            );
        }
        if u64::from_le_bytes(magic) != RING_MAGIC {
            return Err(RingError::BadHeader("magic"));
        }
        if u32::from_le_bytes(version) != RING_VERSION {
            return Err(RingError::BadHeader("version"));
        }
        if u64::from_le_bytes(capacity) != cap as u64 {
            return Err(RingError::BadHeader("capacity mismatch"));
        }
        Ok((map, cap))
    }

    fn atomic(&self, off: usize) -> &AtomicU64 {
        // SAFETY: `off` is a fixed, 8-byte-aligned offset in the (page-aligned)
        // header page; AtomicU64 has the same layout as u64.
        unsafe { &*(self.ptr.as_ptr().add(off) as *const AtomicU64) }
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: header page is inside the mapping.
        unsafe { self.ptr.as_ptr().add(RING_HEADER_LEN) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: unmapping exactly what `mmap` returned.
        unsafe {
            libc::munmap(self.ptr.as_ptr() as *mut libc::c_void, self.len);
        }
    }
}

/// Producer side (encode worker). Single writer per ring.
pub struct RingWriter {
    map: Mapping,
    cap: u64,
    head: u64,
}

impl RingWriter {
    /// Map an unsealed ring writable. Fails once the ring is sealed.
    pub fn from_fd(fd: BorrowedFd<'_>) -> Result<Self, RingError> {
        let (map, cap) = Mapping::new(fd, true)?;
        let head = map.atomic(OFF_COMMIT).load(Ordering::Acquire);
        Ok(Self {
            map,
            cap: cap as u64,
            head,
        })
    }

    pub fn capacity(&self) -> usize {
        self.cap as usize
    }

    /// Append one record. [`RingError::TooLarge`] when empty or larger than
    /// half the ring (send it inline instead).
    pub fn write(&mut self, data: &[u8]) -> Result<RingSlice, RingError> {
        let len = data.len() as u64;
        if len == 0 || len > self.cap / 2 {
            return Err(RingError::TooLarge);
        }
        let len32 = u32::try_from(len).map_err(|_| RingError::TooLarge)?;
        let mut pos = self.head.div_ceil(ALIGN) * ALIGN;
        let off = pos % self.cap;
        if off + len > self.cap {
            // Never split a record across the end: skip to the next lap.
            pos += self.cap - off;
        }
        let end = pos + len;
        // Publish the overwrite range before touching the bytes.
        self.map.atomic(OFF_RESERVE).store(end, Ordering::Relaxed);
        fence(Ordering::Release);
        // SAFETY: `off + len <= cap` (checked above), so the copy stays inside
        // the data region; `data` does not alias the mapping.
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr(),
                self.map.data().add((pos % self.cap) as usize),
                data.len(),
            );
        }
        self.map.atomic(OFF_COMMIT).store(end, Ordering::Release);
        self.head = end;
        Ok(RingSlice { pos, len: len32 })
    }
}

/// Consumer side (compositor / `metis-rudp-host`). Read-only mapping.
pub struct RingReader {
    map: Mapping,
    cap: u64,
    id: u64,
    fd: OwnedFd,
}

impl RingReader {
    /// Map a **sealed** ring read-only. `id` is the compositor-assigned ring id.
    pub fn from_fd(fd: OwnedFd, id: u64) -> Result<Self, RingError> {
        if !is_sealed(fd.as_fd())? {
            return Err(RingError::BadHeader("ring is not sealed"));
        }
        let (map, cap) = Mapping::new(fd.as_fd(), false)?;
        Ok(Self {
            map,
            cap: cap as u64,
            id,
            fd,
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn capacity(&self) -> usize {
        self.cap as usize
    }

    /// The ring fd (to pass on to another reader process).
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Copy the record at `s` into `out` (cleared first).
    pub fn read_into(&self, s: RingSlice, out: &mut Vec<u8>) -> Result<(), RingError> {
        out.clear();
        let len = u64::from(s.len);
        if len == 0 || len > self.cap / 2 {
            return Err(RingError::Invalid);
        }
        let off = s.pos % self.cap;
        if off + len > self.cap {
            return Err(RingError::Invalid);
        }
        let end = s.pos.checked_add(len).ok_or(RingError::Invalid)?;
        if end > self.map.atomic(OFF_COMMIT).load(Ordering::Acquire) {
            return Err(RingError::Invalid);
        }
        let limit = s.pos.saturating_add(self.cap);
        if self.map.atomic(OFF_RESERVE).load(Ordering::Acquire) > limit {
            return Err(RingError::Overwritten);
        }
        out.reserve(s.len as usize);
        // SAFETY: `off + len <= cap` keeps the source inside the data region,
        // and `out` has `len` bytes of spare capacity. The producer may write
        // concurrently; the `reserve` re-check below discards such copies.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.map.data().add(off as usize),
                out.as_mut_ptr(),
                s.len as usize,
            );
            out.set_len(s.len as usize);
        }
        fence(Ordering::Acquire);
        if self.map.atomic(OFF_RESERVE).load(Ordering::Relaxed) > limit {
            out.clear();
            return Err(RingError::Overwritten);
        }
        Ok(())
    }

    pub fn read(&self, s: RingSlice) -> Result<Vec<u8>, RingError> {
        let mut out = Vec::new();
        self.read_into(s, &mut out)?;
        Ok(out)
    }
}

/// A record in a specific ring (what an encoded packet carries instead of its
/// bytes until something actually needs them).
#[derive(Debug, Clone)]
pub struct RingRef {
    pub reader: std::sync::Arc<RingReader>,
    pub slice: RingSlice,
}

impl RingRef {
    pub fn len(&self) -> usize {
        self.slice.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.slice.len == 0
    }

    pub fn read_into(&self, out: &mut Vec<u8>) -> Result<(), RingError> {
        self.reader.read_into(self.slice, out)
    }
}

impl std::fmt::Debug for RingReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RingReader")
            .field("id", &self.id)
            .field("capacity", &self.cap)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(cap: usize) -> (RingWriter, RingReader) {
        let fd = create_ring(cap).expect("create");
        let w = RingWriter::from_fd(fd.as_fd()).expect("writer");
        seal_ring(fd.as_fd()).expect("seal");
        let r = RingReader::from_fd(fd, 7).expect("reader");
        (w, r)
    }

    #[test]
    fn roundtrip_and_alignment() {
        let (mut w, r) = pair(RING_MIN_DATA);
        let a = w.write(b"hello").expect("a");
        let b = w.write(b"world!").expect("b");
        assert_eq!(a.pos, 0);
        assert_eq!(b.pos, 64);
        assert_eq!(r.read(a).expect("ra"), b"hello");
        assert_eq!(r.read(b).expect("rb"), b"world!");
        assert_eq!(r.id(), 7);
    }

    #[test]
    fn wraps_without_splitting_and_detects_lapping() {
        let (mut w, r) = pair(RING_MIN_DATA);
        let big = vec![0xAB; RING_MIN_DATA / 2 - 1000];
        let first = w.write(&big).expect("first");
        let second = w.write(&big).expect("second");
        // Third record does not fit before the end → next lap, offset 0.
        let tail = vec![7u8; 4000];
        let third = w.write(&tail).expect("third");
        assert_eq!(third.pos, RING_MIN_DATA as u64);
        assert_eq!(r.read(third).expect("third"), tail);
        assert_eq!(r.read(second).expect("second still valid").len(), big.len());
        // `first` occupied offset 0 of the previous lap: overwritten.
        assert!(matches!(r.read(first), Err(RingError::Overwritten)));
    }

    #[test]
    fn rejects_bad_descriptors() {
        let (mut w, r) = pair(RING_MIN_DATA);
        let ok = w.write(b"x").expect("x");
        let uncommitted = RingSlice {
            pos: ok.pos + 64,
            len: 1,
        };
        assert!(matches!(r.read(uncommitted), Err(RingError::Invalid)));
        let zero = RingSlice { pos: 0, len: 0 };
        assert!(matches!(r.read(zero), Err(RingError::Invalid)));
        let straddle = RingSlice {
            pos: RING_MIN_DATA as u64 - 8,
            len: 16,
        };
        assert!(matches!(r.read(straddle), Err(RingError::Invalid)));
        let overflow = RingSlice {
            pos: u64::MAX - 2,
            len: 8,
        };
        assert!(matches!(r.read(overflow), Err(RingError::Invalid)));
    }

    #[test]
    fn oversized_record_falls_back() {
        let (mut w, _r) = pair(RING_MIN_DATA);
        assert!(matches!(w.write(&[]), Err(RingError::TooLarge)));
        let huge = vec![0u8; RING_MIN_DATA / 2 + 1];
        assert!(matches!(w.write(&huge), Err(RingError::TooLarge)));
    }

    #[test]
    fn sealed_ring_refuses_writable_map_and_resize() {
        let fd = create_ring(RING_MIN_DATA).expect("create");
        seal_ring(fd.as_fd()).expect("seal");
        assert!(RingWriter::from_fd(fd.as_fd()).is_err());
        let file = std::fs::File::from(fd.try_clone().expect("dup"));
        assert!(file.set_len(RING_HEADER_LEN as u64).is_err());
        assert!(RingReader::from_fd(fd, 1).is_ok());
    }

    #[test]
    fn reader_requires_seal_and_valid_header() {
        let fd = create_ring(RING_MIN_DATA).expect("create");
        assert!(matches!(
            RingReader::from_fd(fd.try_clone().expect("dup"), 1),
            Err(RingError::BadHeader(_))
        ));
        let file = std::fs::File::from(fd.try_clone().expect("dup"));
        file.write_all_at(b"garbage!", 0).expect("scribble");
        seal_ring(fd.as_fd()).expect("seal");
        assert!(matches!(
            RingReader::from_fd(fd, 1),
            Err(RingError::BadHeader("magic"))
        ));
    }

    #[test]
    fn sizing_clamps() {
        assert_eq!(ring_size_for(1_000, 640, 480), RING_MIN_DATA);
        assert_eq!(ring_size_for(1_000_000, 7680, 4320), RING_MAX_DATA);
        let mid = ring_size_for(40_000, 1920, 1080);
        assert!((10_000_000..10_000_000 + 64 * 1024).contains(&mid));
        assert!(mid.is_multiple_of(64 * 1024));
    }
}
