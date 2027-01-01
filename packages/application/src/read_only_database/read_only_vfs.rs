use rusqlite::ffi;
use std::{
    ffi::{c_char, c_int},
    ptr,
    sync::OnceLock,
};

const NAME: &std::ffi::CStr = c"velune-native-draft";

pub(super) fn name() -> rusqlite::Result<&'static str> {
    static REGISTERED: OnceLock<c_int> = OnceLock::new();
    let result = *REGISTERED.get_or_init(register);
    if result == ffi::SQLITE_OK {
        Ok("velune-native-draft")
    } else {
        Err(rusqlite::Error::SqliteFailure(
            ffi::Error::new(result),
            None,
        ))
    }
}

fn register() -> c_int {
    // SQLite keeps the address of a registered VFS. This non-default VFS lives
    // for the process and keeps the Unix implementation's application data.
    unsafe {
        let result = ffi::sqlite3_initialize();
        if result != ffi::SQLITE_OK {
            return result;
        }
        let unix = ffi::sqlite3_vfs_find(c"unix".as_ptr());
        if unix.is_null() || (*unix).xOpen.is_none() {
            return ffi::SQLITE_NOTFOUND;
        }
        let mut vfs = Box::new(ptr::read(unix));
        vfs.pNext = ptr::null_mut();
        vfs.zName = NAME.as_ptr();
        vfs.xOpen = Some(open);
        vfs.xDelete = Some(delete);
        let result = ffi::sqlite3_vfs_register(vfs.as_mut(), 0);
        if result == ffi::SQLITE_OK {
            Box::leak(vfs);
        }
        result
    }
}

unsafe extern "C" fn open(
    vfs: *mut ffi::sqlite3_vfs,
    path: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    if flags & (ffi::SQLITE_OPEN_MAIN_DB | ffi::SQLITE_OPEN_WAL) == 0 {
        return ffi::SQLITE_READONLY;
    }
    // SQLite requests READWRITE | CREATE for WAL even on a read-only connection.
    // Reuse Unix locking but never let that request open or create a writable file.
    let flags = (flags & !(ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE))
        | ffi::SQLITE_OPEN_READONLY;
    unsafe {
        let unix = ffi::sqlite3_vfs_find(c"unix".as_ptr());
        match (*unix).xOpen {
            Some(open) => open(vfs, path, file, flags, out_flags),
            None => ffi::SQLITE_NOTFOUND,
        }
    }
}

unsafe extern "C" fn delete(_: *mut ffi::sqlite3_vfs, _: *const c_char, _: c_int) -> c_int {
    ffi::SQLITE_READONLY
}
