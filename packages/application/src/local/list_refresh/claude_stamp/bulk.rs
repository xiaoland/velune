use super::{ClaudeStamp, FileStamp};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::Path,
};

const COMMON: u32 = libc::ATTR_CMN_NAME
    | libc::ATTR_CMN_DEVID
    | libc::ATTR_CMN_OBJTYPE
    | libc::ATTR_CMN_MODTIME
    | libc::ATTR_CMN_CHGTIME
    | libc::ATTR_CMN_ACCESSMASK
    | libc::ATTR_CMN_FILEID;
const FILE: u32 = libc::ATTR_FILE_DATALENGTH;
// enum vtype in sys/vnode.h.
const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;

#[repr(align(8))]
struct Buffer([u8; 64 * 1024]);

pub(super) fn read(root: &Path) -> Option<ClaudeStamp> {
    let mut files = vec![(OsString::new(), fs::metadata(root).ok()?.into())];
    read_directory(root, &mut Buffer([0; 64 * 1024]), &mut files)?;
    Some(ClaudeStamp(files))
}

fn read_directory(
    path: &Path,
    buffer: &mut Buffer,
    files: &mut Vec<(OsString, FileStamp)>,
) -> Option<()> {
    let directory = File::open(path).ok()?;
    let mut attributes = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: COMMON | libc::ATTR_CMN_RETURNED_ATTRS,
        volattr: 0,
        dirattr: 0,
        fileattr: FILE,
        forkattr: 0,
    };
    let mut folders = Vec::new();
    loop {
        // The aligned buffer and attributes stay live for the whole call.
        let count = unsafe {
            libc::getattrlistbulk(
                directory.as_raw_fd(),
                std::ptr::from_mut(&mut attributes).cast(),
                buffer.0.as_mut_ptr().cast(),
                buffer.0.len(),
                0,
            )
        };
        if count < 0 {
            return None;
        }
        if count == 0 {
            break;
        }
        let mut records = &buffer.0[..];
        for _ in 0..count {
            let length = u32::from_ne_bytes(field(records, 0)?) as usize;
            let (entry, remaining) = records.split_at_checked(length)?;
            records = remaining;
            read_entry(entry, files, &mut folders)?;
        }
    }
    drop(directory);
    for name in folders {
        let child = path.join(&name);
        files.push((name, fs::symlink_metadata(&child).ok()?.into()));
        read_directory(&child, buffer, files)?;
    }
    Some(())
}

fn field<const N: usize>(record: &[u8], offset: usize) -> Option<[u8; N]> {
    record.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

fn read_entry(
    record: &[u8],
    files: &mut Vec<(OsString, FileStamp)>,
    folders: &mut Vec<OsString>,
) -> Option<()> {
    // Each record begins with its length and the 20-byte returned-attribute mask.
    let common = u32::from_ne_bytes(field(record, 4)?);
    let file = u32::from_ne_bytes(field(record, 16)?);
    let required = libc::ATTR_CMN_NAME | libc::ATTR_CMN_DEVID | libc::ATTR_CMN_OBJTYPE;
    if common & required != required {
        return None;
    }
    let kind = u32::from_ne_bytes(field(record, 36)?);
    if kind == VLNK {
        return Some(());
    }
    let offset = 24_usize.checked_add_signed(i32::from_ne_bytes(field(record, 24)?) as isize)?;
    let length = u32::from_ne_bytes(field(record, 28)?) as usize;
    let name = record.get(offset..offset.checked_add(length)?)?;
    let name = OsStr::from_bytes(name.strip_suffix(b"\0")?);
    if kind == VDIR {
        if name != "subagents" {
            folders.push(name.to_owned());
        }
        return Some(());
    }
    if Path::new(name).extension().is_none_or(|ext| ext != "jsonl") {
        return Some(());
    }
    if kind != VREG || common & COMMON != COMMON || file & FILE != FILE {
        return None;
    }
    files.push((
        name.to_owned(),
        FileStamp {
            device: i32::from_ne_bytes(field(record, 32)?) as u64,
            modified: (
                i64::from_ne_bytes(field(record, 40)?),
                i64::from_ne_bytes(field(record, 48)?),
            ),
            changed: (
                i64::from_ne_bytes(field(record, 56)?),
                i64::from_ne_bytes(field(record, 64)?),
            ),
            mode: u32::from_ne_bytes(field(record, 72)?) & !u32::from(libc::S_IFMT)
                | u32::from(libc::S_IFREG),
            inode: u64::from_ne_bytes(field(record, 76)?),
            bytes: u64::from_ne_bytes(field(record, 84)?),
        },
    ));
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::fs::symlink};
    use velune_test_support::TempRoot;

    #[test]
    fn bulk_stamp_matches_portable_and_observes_in_place_writes() {
        let root = TempRoot::new("claude-bulk-stamp");
        root.write("work/session.jsonl", "first");
        root.write("work/subagents/agent.jsonl", "ignored");
        root.write("work/notes.txt", "ignored");
        symlink(root.join("work/session.jsonl"), root.join("alias.jsonl")).unwrap();
        let before = read(&root).expect("bulk attributes available for the fixture");
        assert_eq!(before, ClaudeStamp::read_portable(&root).unwrap());

        root.write("work/subagents/agent.jsonl", "changed");
        assert_eq!(read(&root).unwrap(), before);
        File::options()
            .append(true)
            .open(root.join("work/session.jsonl"))
            .unwrap()
            .write_all(b" second")
            .unwrap();
        let after = read(&root).unwrap();
        assert_ne!(after, before);
        assert_eq!(after, ClaudeStamp::read_portable(&root).unwrap());
    }
}
