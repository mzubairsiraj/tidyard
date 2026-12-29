//! Minimal hand-rolled Win32 FFI (Phase 7 preparation).
//!
//! Decision: no `windows`/`windows-sys` dependency. We need exactly six
//! calls (`GetCompressedFileSizeW`, `GetDiskFreeSpaceW`,
//! `GetDiskFreeSpaceExW`, `CreateFileW` + `GetFileInformationByHandle`,
//! Toolhelp process snapshot); declaring them directly keeps the
//! dependency tree (and license surface) unchanged, matching the
//! Phase 2 decision to hand-roll the Docker HTTP transport instead of
//! pulling ~70 crates for two GETs. `windows-sys` is MIT OR Apache-2.0
//! and would be acceptable if the FFI surface grows — revisit then.
//!
//! Everything here is `#[cfg(windows)]` and read-only: handles are
//! opened with `FILE_READ_ATTRIBUTES` and full sharing, nothing is
//! written, no process is touched. Every failure returns `None`/empty
//! so callers fall back conservatively (apparent size, Unknown
//! process check) — never false-safe.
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
    fn SetLastError(error_code: u32);
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> Handle;
    fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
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
/// process's cwd (see process.rs). Empty on snapshot failure.
pub fn process_names() -> Vec<(u32, String)> {
    // SAFETY: documented flags; pid 0 = all processes for SNAPPROCESS.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return Vec::new();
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
    out
}
