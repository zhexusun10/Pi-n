//! A small fallback for large sparse files on non-reflink volumes. Never
//! materialize an ordinary dense seed. Each output owns its own writable inode.
use super::{is_link, write_new};
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

const BLOCK: u64 = 64 * 1024;
// Even a sparse VM image can have many GiB of resident data. Bound the extra
// storage retained by one immutable view, not the size of the project file.
pub(crate) const SEED_BUDGET: u64 = 16 * 1024 * 1024;

#[cfg(windows)]
fn allocated(path: &Path, metadata: &fs::Metadata) -> Option<u64> {
    use std::os::windows::fs::MetadataExt;
    if metadata.file_attributes() & 0x200 == 0 {
        // FILE_ATTRIBUTE_SPARSE_FILE
        return None;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCompressedFileSizeW(path: *const u16, high: *mut u32) -> u32;
    }
    let path = crate::path_identity::windows_api_path(path).ok()?;
    let mut high = 0;
    // SAFETY: path is NUL terminated; high points to a writable DWORD. Treat
    // the ambiguous INVALID_FILE_SIZE result as ineligible, never as zero.
    let low = unsafe { GetCompressedFileSizeW(path.as_ptr(), &mut high) };
    (low != u32::MAX).then_some((u64::from(high) << 32) | u64::from(low))
}

#[cfg(unix)]
fn allocated(_: &Path, metadata: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(metadata.blocks().saturating_mul(512))
}

pub(crate) fn cost(path: &Path, metadata: &fs::Metadata) -> Option<u64> {
    if !metadata.is_file() || is_link(metadata) {
        return None;
    }
    let bytes = allocated(path, metadata)?.max(BLOCK);
    (bytes <= SEED_BUDGET && bytes <= metadata.len() / 8).then_some(bytes)
}

#[cfg(windows)]
fn enable(output: &fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    let mut returned = 0;
    // SAFETY: FSCTL_SET_SPARSE with a null input marks the new file sparse.
    // The handle is live and synchronous throughout the call.
    let ok = unsafe {
        super::DeviceIoControl(
            output.as_raw_handle(),
            0x0009_00c4,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn enable(_: &fs::File) -> io::Result<()> {
    Ok(())
}

/// Only copy allocated ranges. Reading logical holes in a many-GiB file just
/// to discover zeroes would undo much of the benefit of preserving sparsity.
#[cfg(windows)]
fn ranges(source: &fs::File, length: u64) -> io::Result<Vec<(u64, u64)>> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Range {
        start: i64,
        len: i64,
    }
    let mut query = Range {
        start: 0,
        len: length.try_into().map_err(|_| io::ErrorKind::InvalidData)?,
    };
    let mut data = vec![Range::default(); 4096];
    let mut returned = 0;
    // SAFETY: FILE_ALLOCATED_RANGE_BUFFER consists of two signed 64-bit
    // integers. Reject truncated/ERROR_MORE_DATA results rather than guessing.
    let ok = unsafe {
        super::DeviceIoControl(
            source.as_raw_handle(),
            0x0009_40cf,
            (&mut query as *mut Range).cast(),
            std::mem::size_of::<Range>() as u32,
            data.as_mut_ptr().cast(),
            std::mem::size_of_val(data.as_slice()) as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let count = returned as usize / std::mem::size_of::<Range>();
    if count > data.len() || count * std::mem::size_of::<Range>() != returned as usize {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data[..count]
        .iter()
        .map(|r| (r.start as u64, r.len as u64))
        .collect())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn ranges(source: &fs::File, length: u64) -> io::Result<Vec<(u64, u64)>> {
    use std::os::fd::AsRawFd;
    let mut result = Vec::new();
    let mut offset = 0;
    while offset < length {
        // SAFETY: the descriptor belongs to this private reader; the caller
        // explicitly repositions it before every read.
        let start =
            unsafe { libc::lseek(source.as_raw_fd(), offset as libc::off_t, libc::SEEK_DATA) };
        if start < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENXIO) {
                break;
            }
            return Err(err);
        }
        let end = unsafe { libc::lseek(source.as_raw_fd(), start, libc::SEEK_HOLE) };
        if end <= start || result.len() >= 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        result.push((start as u64, (end - start) as u64));
        offset = end as u64;
    }
    Ok(result)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn ranges(_: &fs::File, _: u64) -> io::Result<Vec<(u64, u64)>> {
    Err(io::ErrorKind::Unsupported.into())
}

pub(crate) fn copy(source: &Path, destination: &Path, budget: u64) -> io::Result<u64> {
    let metadata = fs::symlink_metadata(source)?;
    let length = metadata.len();
    let limit = budget.min(SEED_BUDGET).min(length / 8);
    if !cost(source, &metadata).is_some_and(|bytes| bytes <= limit) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut input = fs::File::open(source)?;
    let extents = ranges(&input, length)?;
    let mut charged = 0u64;
    let mut end = 0;
    for &(start, len) in &extents {
        if start < end || start >= length || len == 0 || len > i64::MAX as u64 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Windows may round the last allocated range past logical EOF.
        end = start.saturating_add(len).min(length);
        charged = charged.saturating_add((end - start).div_ceil(BLOCK) * BLOCK);
        if charged > limit {
            return Err(io::ErrorKind::Unsupported.into());
        }
    }
    write_new(destination, |output| {
        enable(output)?;
        for (start, len) in extents {
            input.seek(SeekFrom::Start(start))?;
            output.seek(SeekFrom::Start(start))?;
            let len = len.min(length - start);
            if io::copy(&mut (&mut input).take(len), output)? != len {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        output.set_len(length)?;
        output.flush()?;
        // Reject a filesystem which expanded the holes despite seeking.
        let actual = allocated(destination, &output.metadata()?)
            .filter(|size| *size <= limit)
            .ok_or(io::ErrorKind::Unsupported)?;
        charged = charged.max(actual);
        Ok(())
    })?;
    Ok(charged.max(BLOCK))
}

#[cfg(test)]
pub(crate) fn fixture(path: &Path, size: u64) {
    let mut file = fs::File::create_new(path).unwrap();
    enable(&file).unwrap();
    file.write_all(b"begin").unwrap();
    file.seek(SeekFrom::Start(size - 13)).unwrap();
    file.write_all(b"tail").unwrap();
    file.set_len(size).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_template_preserves_holes_tail_and_independent_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("sparse");
        let to = tmp.path().join("private");
        let size = 32 * 1024 * 1024 + 11;
        fixture(&from, size);
        assert!(copy(&from, &to, 1).is_err());
        assert!(!to.exists());
        let charged = copy(&from, &to, SEED_BUDGET).unwrap();
        assert!(charged < size / 8);
        let resident = allocated(&to, &fs::metadata(&to).unwrap()).unwrap();
        assert!(resident <= charged);
        eprintln!("sparse copy: logical={size} allocated={resident} charged={charged}");
        let bytes = fs::read(&to).unwrap();
        assert_eq!(bytes.len() as u64, size);
        assert_eq!(&bytes[..5], b"begin");
        assert!(bytes[5..size as usize - 13].iter().all(|b| *b == 0));
        assert_eq!(&bytes[size as usize - 13..], b"tail\0\0\0\0\0\0\0\0\0");
        fs::write(&to, b"private").unwrap();
        assert_eq!(fs::metadata(&from).unwrap().len(), size);
    }
}
