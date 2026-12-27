//! Where the bytes of a playing attachment live: a small file in memory, a large one in a temporary file.
//!
//! The temporary file is read through a read-only mapping, so its bytes are the system's file cache and not this
//! process's private memory, however long the file is. It is deleted with the last reader: on Windows the system deletes
//! it when its handle closes (also when the process dies), elsewhere its name is removed as soon as it is open. What a
//! power cut leaves behind is removed by [`sweep`].

use memmap2::Mmap;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

/// The largest attachment played: Discord's largest upload.
pub(crate) const MAX_FILE_BYTES: usize = 500 * 1024 * 1024;
/// A file up to this long stays in memory.
pub(crate) const MEMORY_MAX: usize = 16 * 1024 * 1024;

/// The folder of the temporary files, in the profile's own cache folder.
fn folder() -> io::Result<PathBuf> {
    crate::storage::cache_dir()
        .map(|dir| dir.join("playing-media"))
        .ok_or_else(|| io::Error::other("no cache folder"))
}

/// Deletes the files a run that ended without closing them left behind. One that is playing, in this or in another
/// instance, stays: on Windows its open handle refuses the deletion, elsewhere it has no name in the folder any more.
pub(crate) fn sweep() {
    if let Ok(folder) = folder() {
        sweep_folder(&folder);
    }
}

fn sweep_folder(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let _ = std::fs::remove_file(entry.path());
    }
}

/// A temporary file of a fixed length, written in any order. Its parts not written yet take no room on the disk.
pub(crate) struct TempFile {
    // Declared before the file: the mapping has to be gone when the handle closes and deletes the file.
    map: Mmap,
    file: File,
    #[cfg(test)]
    pub(crate) path: PathBuf,
}

impl TempFile {
    /// A new file of `len` bytes (not 0).
    pub(crate) fn create(len: usize) -> io::Result<Self> {
        static SWEPT: Once = Once::new();
        let folder = folder()?;
        std::fs::create_dir_all(&folder)?;
        SWEPT.call_once(|| sweep_folder(&folder));
        let path = folder.join(format!("{}.part", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE,
            };
            options
                .share_mode(0)
                .attributes(FILE_ATTRIBUTE_TEMPORARY.0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0);
        }
        let file = options.open(&path)?;
        #[cfg(not(windows))]
        std::fs::remove_file(&path)?;
        make_sparse(&file);
        file.set_len(len as u64)?;
        // SAFETY: the file is this process's alone (no sharing on Windows, no name elsewhere) and never gets shorter.
        // Its bytes are written once each, before `State` in `video_source` hands out the range they are in.
        let map = unsafe { Mmap::map(&file)? };
        Ok(Self {
            map,
            file,
            #[cfg(test)]
            path,
        })
    }

    /// Writes `bytes` at `offset`. A full disk is an error here, not a fault while reading.
    pub(crate) fn write_at(&self, offset: usize, bytes: &[u8]) -> io::Result<()> {
        if offset.saturating_add(bytes.len()) > self.map.len() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::FileExt::write_all_at(&self.file, bytes, offset as u64)
        }
        #[cfg(windows)]
        {
            let mut done = 0;
            while done < bytes.len() {
                let count = std::os::windows::fs::FileExt::seek_write(
                    &self.file,
                    &bytes[done..],
                    (offset + done) as u64,
                )?;
                if count == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                done += count;
            }
            Ok(())
        }
    }

    /// The file's first `len` bytes. Those not written yet read as zeros.
    pub(crate) fn bytes(&self, len: usize) -> &[u8] {
        &self.map[..len.min(self.map.len())]
    }
}

/// Lets the file have holes, so a piece written far into it does not first fill everything before it with zeros. A
/// file system that cannot is left to do that.
fn make_sparse(file: &File) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::IO::DeviceIoControl;
        use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;
        let mut returned = 0;
        // SAFETY: the handle is open for the whole call, and the control takes no buffers.
        let _ = unsafe {
            DeviceIoControl(
                HANDLE(file.as_raw_handle()),
                FSCTL_SET_SPARSE,
                None,
                0,
                None,
                0,
                Some(&mut returned),
                None,
            )
        };
    }
    #[cfg(not(windows))]
    let _ = file;
}

/// A whole file, in memory or on disk. Clones share it.
#[derive(Clone)]
pub(crate) enum FileBytes {
    Memory(Arc<Vec<u8>>),
    /// The file's length, which the temporary file may be longer than.
    Disk(Arc<TempFile>, usize),
}

impl std::ops::Deref for FileBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Memory(bytes) => bytes,
            Self::Disk(file, len) => file.bytes(*len),
        }
    }
}

impl AsRef<[u8]> for FileBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl From<Arc<Vec<u8>>> for FileBytes {
    fn from(bytes: Arc<Vec<u8>>) -> Self {
        Self::Memory(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temporary_file_is_written_in_any_order_and_goes_with_its_last_reader() {
        let file = Arc::new(TempFile::create(3 * 1024 * 1024).unwrap());
        let path = file.path.clone();
        file.write_at(2 * 1024 * 1024, b"end").unwrap();
        file.write_at(0, b"start").unwrap();
        let bytes = FileBytes::Disk(Arc::clone(&file), 2 * 1024 * 1024 + 3);
        drop(file);
        assert_eq!(&bytes[..5], b"start");
        assert_eq!(&bytes[2 * 1024 * 1024..], b"end");
        // The sweep of this or another instance leaves a playing file alone.
        sweep();
        assert_eq!(path.exists(), cfg!(windows));
        assert_eq!(&bytes[..5], b"start");
        drop(bytes);
        assert!(!path.exists());
    }

    #[test]
    fn a_piece_past_the_end_is_refused() {
        let file = TempFile::create(8).unwrap();
        assert!(file.write_at(6, b"abc").is_err());
        assert!(file.write_at(usize::MAX, b"abc").is_err());
        file.write_at(5, b"abc").unwrap();
        assert_eq!(file.bytes(100), b"\0\0\0\0\0abc");
    }

    #[test]
    fn leftovers_of_a_crash_are_swept() {
        let folder = std::env::temp_dir().join(format!("gravecord-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let left = folder.join("left.part");
        std::fs::write(&left, b"left").unwrap();
        sweep_folder(&folder);
        assert!(!left.exists());
        std::fs::remove_dir(&folder).unwrap();
    }
}
