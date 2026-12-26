//! A file ID identifies an object, not a directory entry. Compare the long
//! name returned by each parent lookup as well as both opened objects.

use super::{approved_path, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_package::filesystem::FilesystemSources;
use kagari_source::source_database::normalize_source_name;
use std::{
    fs::{File, OpenOptions},
    io::{self, Error},
    mem::size_of,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_ID_INFO, FILE_READ_ATTRIBUTES, FileIdInfo, FindClose, FindFirstFileW,
        GetFileInformationByHandleEx, WIN32_FIND_DATAW,
    },
};

pub(super) fn local_key(path: &Path) -> Option<String> {
    normalize_source_name(path.to_str()?.strip_prefix(r"\\?\")?).ok()
}

pub(super) fn same_entry(
    disk: &FilesystemSources,
    name: &str,
    approved: &Path,
    other: &str,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    let Some(candidate) = approved_path(disk, other)? else {
        return Ok(false);
    };
    if approved != candidate {
        return Ok(false);
    }
    let mut a = disk.root().to_owned();
    let mut b = a.clone();
    let mut right = other.split('/').skip(1);
    for component in name.split('/').skip(1) {
        check_cancel(cancel)?;
        let Some(alternate) = right.next() else {
            return Ok(false);
        };
        a.push(component);
        b.push(alternate);
        let inspect = |path: &Path| {
            entry(path).map_err(|error| format!("ambiguous input: {}: {error}", path.display()))
        };
        if inspect(&a)? != inspect(&b)? {
            return Ok(false);
        }
    }
    Ok(right.next().is_none())
}

#[derive(PartialEq)]
struct Entry {
    name: [u16; 260],
    volume: u64,
    id: [u8; 16],
}

fn entry(path: &Path) -> io::Result<Entry> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: the path is NUL terminated, data is writable and the only
    // successful search handle is closed here, before any fallible work.
    unsafe {
        let find = FindFirstFileW(wide.as_ptr(), &mut data);
        if find == INVALID_HANDLE_VALUE {
            return Err(Error::last_os_error());
        }
        FindClose(find);
    }
    if data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Error::other("unproven alias through a reparse point"));
    }
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let (volume, id) = file_id(&file)?;
    Ok(Entry {
        name: data.cFileName,
        volume,
        id,
    })
}

pub(super) fn file_id(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: file owns the live handle; FileIdInfo writes exactly FILE_ID_INFO.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(Error::last_os_error());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}
