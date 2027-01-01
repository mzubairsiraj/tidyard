//! Minimal hand-rolled Win32 FFI (Phase 7 preparation).
//!
//! Decision: no `windows`/`windows-sys` dependency. We need a
//! handful of calls (`GetCompressedFileSizeW`, `GetDiskFreeSpaceW`,
//! `GetDiskFreeSpaceExW`, `CreateFileW` + `GetFileInformationByHandle`,
//! `GetFileAttributesW`, Toolhelp process snapshot); declaring them
//! directly keeps the
//! dependency tree (and license surface) unchanged, matching the
//! Phase 2 decision to hand-roll the Docker HTTP transport instead of
//! pulling ~70 crates for two GETs. `windows-sys` is MIT OR Apache-2.0
//! and would be acceptable if the FFI surface grows — revisit then.
//!
//! Everything here is `#[cfg(windows)]` and read-only except
//! `move_file_no_replace` (the quarantine engine's no-replace
//! rename) and the store-lock byte-range lock (`lock_file_exclusive`):
//! handles are opened with `FILE_READ_ATTRIBUTES` and full sharing,
//! no process is touched. Every failure returns `None` so callers
//! fall back conservatively (apparent size, Unknown process check,
//! lock contention) — never false-safe. In particular a failed
//! Toolhelp snapshot is `None` (Unknown), never an empty process
//! list that could be read as "holder pid is dead".
//!
//! Validated on Muhammad's Windows machine 2026-12-29 (doctor,
//! allocated/hardlink fixture exact, Docker pipe live). Phase C
//! performance work: ordinary files no longer pay a
//! `GetCompressedFileSizeW` call per file (see `allocated_bytes`).

#![cfg(windows)]

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

type Handle = *mut core::ffi::c_void;
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const INVALID_FILE_SIZE: u32 = 0xFFFF_FFFF;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004; // R|W|DELETE
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // allow opening directories
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FileTime {
    low: u32,
    high: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ByHandleFileInformation {
    file_attributes: u32,
    creation_time: FileTime,
    last_access_time: FileTime,
    last_write_time: FileTime,
    volume_serial_number: u32,
    file_size_high: u32,
    file_size_low: u32,
    number_of_links: u32,
    file_index_high: u32,
    file_index_low: u32,
}

#[repr(C)]
struct ProcessEntry32W {
    size: u32,
    usage: u32,
    process_id: u32,
    default_heap_id: usize,
    module_id: u32,
    threads: u32,
    parent_process_id: u32,
    pri_class_base: i32,
    flags: u32,
    exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCompressedFileSizeW(file_name: *const u16, file_size_high: *mut u32) -> u32;
    fn GetDiskFreeSpaceW(
        root_path_name: *const u16,
        sectors_per_cluster: *mut u32,
        bytes_per_sector: *mut u32,
        number_of_free_clusters: *mut u32,
        total_number_of_clusters: *mut u32,
    ) -> i32;
    fn GetDiskFreeSpaceExW(
        directory_name: *const u16,
        free_bytes_available: *mut u64,
        total_number_of_bytes: *mut u64,
        total_number_of_free_bytes: *mut u64,
    ) -> i32;
    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *mut core::ffi::c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: Handle,
    ) -> Handle;
    fn GetFileInformationByHandle(
        file: Handle,
        file_information: *mut ByHandleFileInformation,
    ) -> i32;
    fn CloseHandle(object: Handle) -> i32;
    fn GetLastError() -> u32;
    fn MoveFileExW(existing_file_name: *const u16, new_file_name: *const u16, flags: u32) -> i32;
    fn SetLastError(error_code: u32);
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> Handle;
    fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
    fn LockFileEx(
        file: Handle,
        flags: u32,
        reserved: u32,
        number_of_bytes_to_lock_low: u32,
        number_of_bytes_to_lock_high: u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn UnlockFileEx(
        file: Handle,
        reserved: u32,
        number_of_bytes_to_unlock_low: u32,
        number_of_bytes_to_unlock_high: u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn GetComputerNameW(buffer: *mut u16, size: *mut u32) -> i32;
    fn GetFileAttributesW(file_name: *const u16) -> u32;
}

/// `OVERLAPPED` for LockFileEx: only the offset fields matter here
/// (the sentinel-byte offset, see `lock_file_exclusive`); the rest
/// must be zeroed.
#[repr(C)]
#[derive(Default)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}

/// NUL-terminated UTF-16 for `path`, with the `\\?\` extended-length
/// prefix for absolute paths so >260-char project trees (deep
/// `node_modules`) don't silently fail. UNC `\\server\share` becomes
/// `\\?\UNC\server\share`. Relative paths are passed through unchanged
/// (the prefix requires absolute, normalized paths).
fn wide_path(path: &Path) -> Vec<u16> {
    let raw: Vec<u16> = path.as_os_str().encode_wide().collect();
    const BS: u16 = b'\\' as u16;
    const FS: u16 = b'/' as u16;
    const Q: u16 = b'?' as u16;
    const COLON: u16 = b':' as u16;
    let already_extended =
        raw.len() >= 4 && raw[0] == BS && raw[1] == BS && raw[2] == Q && raw[3] == BS;
    let is_unc = !already_extended && raw.len() >= 2 && raw[0] == BS && raw[1] == BS;
    let is_drive_absolute = raw.len() >= 3
        && (raw[0] as u8).is_ascii_alphabetic()
        && raw[1] == COLON
        && (raw[2] == BS || raw[2] == FS);
    // Phase C: build the prefixed path directly in UTF-16. The old
    // version round-tripped through String (lossy conversion + format!)
    // on every call, i.e. twice per scanned file.
    let mut out: Vec<u16> = if already_extended {
        raw
    } else if is_unc {
        let mut v: Vec<u16> = "\\\\?\\UNC\\".encode_utf16().collect();
        v.extend_from_slice(&raw[2..]);
        v
    } else if is_drive_absolute {
        let mut v: Vec<u16> = "\\\\?\\".encode_utf16().collect();
        v.extend(raw.iter().map(|&c| if c == FS { BS } else { c }));
        v
    } else {
        raw
    };
    out.push(0);
    out
}

/// Actual storage bytes for a file (compressed/sparse aware), rounded
/// up to the volume cluster size to match Explorer's "Size on disk".
/// `None` on any failure — caller falls back to apparent size.
pub fn allocated_bytes(path: &Path, apparent: u64, file_attributes: u32) -> Option<u64> {
    if apparent == 0 {
        return Some(0); // empty file: no data clusters (MFT-resident)
    }
    let cluster = cluster_size(path).unwrap_or(4096).max(1);
    if !crate::scan::stored_size_needs_query(file_attributes) {
        // Ordinary file: stored bytes == apparent bytes, and Explorer
        // rounds up to whole clusters. Identical result to querying
        // GetCompressedFileSizeW (which returns the file size for
        // uncompressed files) without opening the file (Phase C).
        return Some(crate::scan::cluster_rounded(apparent, cluster));
    }
    let wide = wide_path(path);
    let mut high: u32 = 0;
    // SAFETY: thread-local error state; cleared so the
    // INVALID_FILE_SIZE ambiguity check below is reliable.
    unsafe { SetLastError(0) };
    // SAFETY: wide is NUL-terminated and outlives the call; high is a
    // valid out-pointer.
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    if low == INVALID_FILE_SIZE {
        // Ambiguous: a file of exactly 0xFFFFFFFF bytes also returns
        // this. Only an error if GetLastError says so.
        // SAFETY: no arguments, thread-local error state.
        if unsafe { GetLastError() } != 0 {
            return None;
        }
    }
    let stored = ((high as u64) << 32) | low as u64;
    Some(crate::scan::cluster_rounded(stored, cluster))
}

/// Cluster (allocation unit) size for the volume containing `path`,
/// cached per drive root. `None` if the query fails.
fn cluster_size(path: &Path) -> Option<u64> {
    // Fast path (Phase C): drive-letter paths resolve through a
    // thread-local cache keyed by the letter — no allocation, no
    // cross-thread mutex. This runs once per scanned file; the old
    // version allocated two Strings and locked a global Mutex each
    // time, serializing the parallel walker.
    if let Some(letter) = drive_letter(path) {
        thread_local! {
            static DRIVE_CLUSTERS: std::cell::RefCell<HashMap<u8, Option<u64>>> =
                std::cell::RefCell::new(HashMap::new());
        }
        return DRIVE_CLUSTERS.with(|cache| {
            if let Some(hit) = cache.borrow().get(&letter) {
                return *hit;
            }
            let root = format!("{}:\\", letter as char);
            let value = query_cluster_size(&root);
            cache.borrow_mut().insert(letter, value);
            value
        });
    }
    // UNC / other shapes: rare, keep the global-cache path.
    let owned = path.to_string_lossy().into_owned();
    let text = owned
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| owned.strip_prefix(r"\\?\").map(str::to_string))
        .unwrap_or(owned);
    let root: String = if text.len() >= 2 && text.as_bytes()[1] == b':' {
        format!("{}:\\", &text[..1])
    } else {
        let rest = text.strip_prefix(r"\\")?;
        // \\server\share\... -> \\server\share\
        let mut parts = rest.splitn(3, '\\');
        match (parts.next(), parts.next()) {
            (Some(server), Some(share)) => format!(r"\\{server}\{share}\"),
            _ => return None,
        }
    };
    static CACHE: OnceLock<Mutex<HashMap<String, Option<u64>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(&root) {
        return *hit;
    }
    let value = query_cluster_size(&root);
    cache.lock().unwrap().insert(root, value);
    value
}

/// Drive letter byte for `X:\...` and `\\?\X:\...` paths, without
/// allocating. `None` for UNC/relative/other shapes.
fn drive_letter(path: &Path) -> Option<u8> {
    let text = path.to_str()?;
    let bytes = text.strip_prefix(r"\\?\").unwrap_or(text).as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        Some(bytes[0].to_ascii_uppercase())
    } else {
        None
    }
}

fn query_cluster_size(root: &str) -> Option<u64> {
    let wide: Vec<u16> = OsStr::new(root)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let (mut sectors, mut bytes) = (0u32, 0u32);
    // SAFETY: wide is NUL-terminated; out-pointers are valid locals.
    let ok = unsafe {
        GetDiskFreeSpaceW(
            wide.as_ptr(),
            &mut sectors,
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 && sectors > 0 && bytes > 0 {
        Some(sectors as u64 * bytes as u64)
    } else {
        None
    }
}

/// `(volume_serial, file_index, number_of_links)` for hardlink dedup.
/// Opens the file read-attributes-only with full sharing; `None` on
/// any failure (caller then counts the file — overcounting allocated
/// bytes is the conservative direction for a reclaim estimate? No:
/// it inflates reclaimable. But dedup failure only matters for files
/// that ARE hardlinked; see scan.rs note).
pub fn file_identity(path: &Path) -> Option<(u64, u64, u32)> {
    let wide = wide_path(path);
    // SAFETY: wide is NUL-terminated and outlives the call; null
    // security attributes / template are documented-valid.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_ALL,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return None;
    }
    let mut info = ByHandleFileInformation::default();
    // SAFETY: handle is valid; info is a valid out-struct.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    // SAFETY: handle from CreateFileW, closed exactly once.
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }
    let index = ((info.file_index_high as u64) << 32) | info.file_index_low as u64;
    Some((
        info.volume_serial_number as u64,
        index,
        info.number_of_links,
    ))
}

/// `(total, free, available_to_caller)` bytes for the volume
/// containing `path`. Available respects quotas; free is physical.
pub fn disk_space(path: &Path) -> Option<(u64, u64, u64)> {
    let wide = wide_path(path);
    let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: wide is NUL-terminated; out-pointers are valid locals.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return None;
    }
    Some((total, free, available))
}

/// `(pid, exe_name)` for every process in a Toolhelp snapshot.
/// Names only — Windows exposes no supported way to read another
/// process's cwd (see process.rs). `None` on snapshot failure:
/// Unknown, never an empty list (an empty list would read as
/// "every pid is dead" to lock stale-detection).
pub fn process_names() -> Option<Vec<(u32, String)>> {
    // SAFETY: documented flags; pid 0 = all processes for SNAPPROCESS.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return None;
    }
    let mut out = Vec::new();
    let mut entry = ProcessEntry32W {
        size: std::mem::size_of::<ProcessEntry32W>() as u32,
        usage: 0,
        process_id: 0,
        default_heap_id: 0,
        module_id: 0,
        threads: 0,
        parent_process_id: 0,
        pri_class_base: 0,
        flags: 0,
        exe_file: [0; 260],
    };
    // SAFETY: snapshot valid; entry.size set as required by the API.
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
    if ok == 0 {
        // A snapshot with no first process is a failure, not proof
        // that no processes exist (the caller itself is running).
        // SAFETY: snapshot handle closed exactly once.
        unsafe { CloseHandle(snapshot) };
        return None;
    }
    while ok != 0 {
        let end = entry
            .exe_file
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.exe_file.len());
        out.push((
            entry.process_id,
            String::from_utf16_lossy(&entry.exe_file[..end]),
        ));
        entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
        // SAFETY: same invariants as Process32FirstW.
        ok = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: snapshot handle closed exactly once.
    unsafe { CloseHandle(snapshot) };
    Some(out)
}

const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
/// ERROR_LOCK_VIOLATION: another handle holds the byte range.
pub const ERROR_LOCK_VIOLATION: u32 = 33;

/// Offset of the single sentinel byte the store lock actually
/// locks (Phase 2 round 2, H1). Windows byte-range locks are
/// *mandatory* for other handles: locking the record range (the
/// old whole-file lock) made the pid/token record unreadable via
/// a second handle, so lock revalidation and the contender's
/// holder message both failed on Windows. Locking one byte at a
/// far offset — well outside the small record at the start of
/// the file — keeps the record readable while contenders still
/// collide on the sentinel. Locking beyond EOF does not extend
/// the file. The record is capped far below this offset when
/// read (see `executor`), so a tampered huge lock file cannot
/// make the record overlap the sentinel in any code path that
/// matters.
pub(crate) const LOCK_SENTINEL_OFFSET: u64 = 1 << 30;

fn sentinel_overlapped() -> Overlapped {
    Overlapped {
        offset: LOCK_SENTINEL_OFFSET as u32,
        offset_high: (LOCK_SENTINEL_OFFSET >> 32) as u32,
        ..Overlapped::default()
    }
}

/// Try to take the exclusive store lock behind `handle`, without
/// waiting: one sentinel byte at [`LOCK_SENTINEL_OFFSET`], never
/// the record range (see there). The lock is held by the open
/// handle and released by the OS if the process dies, so a
/// crashed holder can never leave a live lock behind.
/// `Err(ERROR_LOCK_VIOLATION)` means another Tidyard holds it; any
/// other error code means the lock could not be taken at all —
/// callers must treat both as contention/refusal, never proceed.
///
/// Runtime-unverified on Windows until Muhammad's validation
/// (steps in `docs/v0.2/phase-2-design.md`, round 2); this is
/// compile/clippy-verified only in the VM.
pub(crate) fn lock_file_exclusive(handle: Handle) -> Result<(), u32> {
    let mut overlapped = sentinel_overlapped();
    // SAFETY: handle is a valid open file handle owned by the
    // caller; overlapped carries the sentinel offset and outlives
    // the call; length is exactly one byte at that offset.
    let ok = unsafe {
        LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        // SAFETY: thread-local error state set by the failed call.
        Err(unsafe { GetLastError() })
    }
}

/// Release a lock taken by [`lock_file_exclusive`]. Best effort:
/// closing the handle releases it anyway.
pub(crate) fn unlock_file(handle: Handle) {
    let mut overlapped = sentinel_overlapped();
    // SAFETY: same invariants as lock_file_exclusive; the range
    // (sentinel offset, one byte) matches the locked range exactly.
    unsafe {
        UnlockFileEx(handle, 0, 1, 0, &mut overlapped);
    }
}

/// `(volume_serial, file_index)` identity of an already-open file
/// handle, for store-lock revalidation (the lock path must still
/// name the file we hold locked). `None` on failure.
pub(crate) fn file_identity_handle(handle: Handle) -> Option<(u64, u64)> {
    let mut info = ByHandleFileInformation::default();
    // SAFETY: handle is valid and owned by the caller; info is a
    // valid out-struct. The handle is NOT closed here.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    if ok == 0 {
        return None;
    }
    let index = ((info.file_index_high as u64) << 32) | info.file_index_low as u64;
    Some((info.volume_serial_number as u64, index))
}

/// NetBIOS computer name, for the store-lock holder record.
/// `None` on failure (callers record "unknown").
pub fn computer_name() -> Option<String> {
    let mut buffer = [0u16; 64];
    let mut size = buffer.len() as u32;
    // SAFETY: buffer/size are valid in/out parameters; on success
    // size is the name length excluding the NUL terminator.
    let ok = unsafe { GetComputerNameW(buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..size as usize]))
}

/// Move/rename `src` to `dst` **without** `MOVEFILE_REPLACE_EXISTING`:
/// the OS refuses if `dst` already exists (ERROR_ALREADY_EXISTS /
/// ERROR_FILE_EXISTS), so a destination created after our existence
/// check is never overwritten. No `MOVEFILE_COPY_ALLOWED` either —
/// a cross-volume move fails with ERROR_NOT_SAME_DEVICE (17) and the
/// caller falls back to its verified copy path. This is the one
/// mutating call in this module; it exists for the quarantine
/// engine's no-replace rename (v0.2 Phase 1, finding H1).
pub fn move_file_no_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    let wide_src = wide_path(src);
    let wide_dst = wide_path(dst);
    // SAFETY: both wide strings are NUL-terminated and outlive the
    // call; flags = 0 means no replace, no copy fallback, no
    // delay-until-reboot.
    let ok = unsafe { MoveFileExW(wide_src.as_ptr(), wide_dst.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        // SAFETY: thread-local error state set by the failed call.
        Err(std::io::Error::from_raw_os_error(
            unsafe { GetLastError() } as i32
        ))
    }
}

const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
/// Open the reparse point itself, never its target (H2): a
/// symlink swapped in after the attribute pre-check is opened
/// as a link and then rejected by handle verification below,
/// instead of redirecting the exclusive open outside the
/// proven tree.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
/// ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION.
const ERROR_SHARING_VIOLATION: u32 = 32;
const ERROR_LOCK_VIOLATION_CODE: u32 = 33;
/// Attributes that must never be opened by the lock probe:
/// reparse points (links), and cloud placeholders whose open
/// could trigger a recall download (OFFLINE / RECALL_ON_OPEN /
/// RECALL_ON_DATA_ACCESS).
const PROBE_SKIP_ATTRIBUTES: u32 = 0x0000_0400 | 0x0000_1000 | 0x0004_0000 | 0x0040_0000;

/// Positive-only lock probe (v0.2 Phase 7, review H2): try to
/// open `path` with `FILE_READ_ATTRIBUTES` only (never
/// `GENERIC_READ` — no data access is requested) and share
/// mode 0, with `FILE_FLAG_OPEN_REPARSE_POINT`, verify the
/// opened handle is a plain file (not a reparse point,
/// directory or cloud placeholder), close immediately, never
/// read a byte. A sharing/lock violation proves another
/// process has the file open incompatibly right now
/// (`LockProbe::Locked` — the only signal). Success proves only
/// that this file, at this instant, could be opened
/// exclusively; any other error (denied, vanished, placeholder,
/// reparse point) is `Unknown`. Absence of a positive proves
/// nothing about the item as a whole — see
/// `docs/v0.2/phase-7-design.md` §1/§2.3.
///
/// Runtime-unverified on Windows until Muhammad's validation;
/// compile/clippy-verified only in the VM.
pub fn file_open_elsewhere(path: &Path) -> crate::agent_activity::LockProbe {
    use crate::agent_activity::LockProbe;
    let wide = wide_path(path);
    // SAFETY: wide is NUL-terminated and outlives the call.
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES || attributes & PROBE_SKIP_ATTRIBUTES != 0 {
        return LockProbe::Unknown;
    }
    // SAFETY: wide is NUL-terminated and outlives the call; null
    // security attributes / template are documented-valid. Share
    // mode 0 is the probe: it fails iff another handle's access
    // or sharing is incompatible. FILE_READ_ATTRIBUTES requests
    // no data access; OPEN_REPARSE_POINT opens a link itself,
    // never its target. No bytes are read.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
        // Handle verification (H2): the attribute pre-check
        // above is racy, so re-check what was actually opened.
        // A reparse point / directory / placeholder handle is
        // Unknown, never NotLocked.
        let mut info = ByHandleFileInformation::default();
        // SAFETY: handle is valid; info is a valid out-struct.
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        // SAFETY: handle from CreateFileW, closed exactly once.
        unsafe { CloseHandle(handle) };
        if ok == 0 || info.file_attributes & (PROBE_SKIP_ATTRIBUTES | FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            return LockProbe::Unknown;
        }
        return LockProbe::NotLocked;
    }
    // SAFETY: thread-local error state set by the failed call.
    match unsafe { GetLastError() } {
        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION_CODE => LockProbe::Locked,
        _ => LockProbe::Unknown,
    }
}
