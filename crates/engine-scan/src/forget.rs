//! A scan reads the head of every file once. The system would keep all of it in memory (16 GB for
//! a large library) in the place of what is really used, so a file that was read is let go.

use std::path::Path;

/// Lets go of what the system keeps of a file; nothing on the disk changes. No error matters here.
#[cfg(target_os = "linux")]
pub(crate) fn forget(file: &Path) {
    if let Ok(f) = std::fs::File::open(file) {
        let _ = rustix::fs::fadvise(&f, 0, None, rustix::fs::Advice::DontNeed);
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn forget(_: &Path) {}

/// [`forget`] once the reads of a job are over, whichever way they end.
pub(crate) struct ForgetAfter<'a>(pub &'a Path);

impl Drop for ForgetAfter<'_> {
    fn drop(&mut self) {
        forget(self.0);
    }
}
