use crate::model::Result;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(windows)]
use std::os::windows::fs::FileExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(unix)]
use std::os::unix::fs::FileExt;

#[cfg(windows)]
fn mark_sparse_file(file: &File) {
    // FSCTL_SET_SPARSE = 0x000900C4
    // Prevents Windows NTFS from synchronously zero-filling gigabytes when segments
    // write near the end of a pre-allocated .splits.part file.
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            hDevice: *mut std::ffi::c_void,
            dwIoControlCode: u32,
            lpInBuffer: *const std::ffi::c_void,
            nInBufferSize: u32,
            lpOutBuffer: *mut std::ffi::c_void,
            nOutBufferSize: u32,
            lpBytesReturned: *mut u32,
            lpOverlapped: *mut std::ffi::c_void,
        ) -> i32;
    }
    let mut bytes_returned: u32 = 0;
    unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
        );
    }
}

/// Direct positional file writer backed by `<target>.splits.part`.
/// Multiple concurrent segment workers write directly to their byte offsets
/// without locks or a post-download file merge step.
#[derive(Clone)]
pub struct PositionalFile {
    file: Arc<File>,
    part_path: PathBuf,
}

impl PositionalFile {
    pub fn part_path_for(final_path: &Path) -> PathBuf {
        let mut os = final_path.as_os_str().to_os_string();
        os.push(".splits.part");
        PathBuf::from(os)
    }

    pub fn open_or_create(final_path: &Path, total_size: Option<u64>) -> Result<Self> {
        if let Some(parent) = final_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part_path = Self::part_path_for(final_path);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&part_path)?;

        #[cfg(windows)]
        mark_sparse_file(&file);

        if let Some(size) = total_size {
            let current_len = file.metadata()?.len();
            if current_len < size {
                file.set_len(size)?;
            }
        }

        Ok(Self {
            file: Arc::new(file),
            part_path,
        })
    }

    /// Writes `data` at exact `offset` bytes from the start of the file.
    pub fn write_all_at(&self, mut offset: u64, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            #[cfg(windows)]
            let written = self.file.seek_write(data, offset)?;
            #[cfg(unix)]
            let written = self.file.write_at(data, offset)?;

            if written == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "Failed to write bytes to disk",
                )
                .into());
            }
            offset += written as u64;
            data = &data[written..];
        }
        Ok(())
    }

    pub fn sync_data(&self) -> Result<()> {
        self.file.sync_data()?;
        Ok(())
    }

    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    /// Atomically renames `<file>.splits.part` to a collision-free final path.
    /// Must be called after all other clones of `PositionalFile` are dropped.
    /// Retries transient Windows Defender / OneDrive sharing locks on `.exe` files
    /// and falls back to copy+remove if rename remains locked.
    pub fn finalize(self, desired_final_path: &Path) -> Result<PathBuf> {
        let _ = self.file.sync_data();
        let part_path = self.part_path.clone();
        drop(self.file);

        let final_path = unique_path(desired_final_path);
        let mut last_err: Option<std::io::Error> = None;

        for attempt in 0..15u32 {
            match std::fs::rename(&part_path, &final_path) {
                Ok(()) => return Ok(final_path),
                Err(e) => {
                    let transient = e.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(e.raw_os_error(), Some(5 | 32 | 33));
                    last_err = Some(e);
                    if !transient {
                        break;
                    }
                    let delay_ms = (50 * (attempt as u64 + 1)).min(300);
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                }
            }
        }

        // Fallback if Windows Defender / OneDrive still holds a read lock on the .part handle:
        // copy into the final path and clean up .part best-effort.
        if std::fs::copy(&part_path, &final_path).is_ok() {
            let _ = std::fs::remove_file(&part_path);
            return Ok(final_path);
        }

        Err(last_err
            .unwrap_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "Failed to finalize downloaded file",
                )
            })
            .into())
    }
}

/// Returns `desired` if it doesn't exist, otherwise `stem (1).ext`, `stem (2).ext`, etc.
pub fn unique_path(desired: &Path) -> PathBuf {
    if !desired.exists() {
        return desired.to_path_buf();
    }
    let parent = desired.parent().unwrap_or_else(|| Path::new("."));
    let stem = desired
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = desired.extension().and_then(|s| s.to_str());

    for idx in 1..=9999 {
        let candidate_name = match ext {
            Some(e) => format!("{stem} ({idx}).{e}"),
            None => format!("{stem} ({idx})"),
        };
        let candidate = parent.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    desired.to_path_buf()
}
