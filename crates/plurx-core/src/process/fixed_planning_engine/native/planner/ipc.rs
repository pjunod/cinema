//! Bounded, sealed request and reply transport for prearmed planner commands.
use super::*;
use std::os::unix::fs::FileExt;

pub(super) fn prepare_request(
    original: &mut SealedPlannerWorker,
    expected_magic: [u8; 4],
    max_request_bytes: usize,
    deadline: Instant,
    continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
    write_request: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    if original.writable_input.is_some() || original.input.is_some() {
        return Err(io::Error::other(
            "original planner request already retained",
        ));
    }
    // SAFETY: a static NUL-terminated name and valid Linux memfd flags.
    let fd = unsafe {
        libc::memfd_create(
            c"plurx-planner-input".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful memfd_create returned this original owned fd.
    original.writable_input = Some(unsafe { File::from_raw_fd(fd) });
    let original_file = original
        .writable_input
        .as_mut()
        .ok_or_else(|| io::Error::other("original writable request missing"))?;
    let mut writer = BoundedRequest {
        file: original_file,
        bytes_remaining: max_request_bytes,
        deadline,
        continuous,
    };
    write_request(&mut writer)?;
    let mut magic = [0; 4];
    original_file.read_exact_at(&mut magic, 0)?;
    if magic != expected_magic {
        return Err(invalid_worker_frame());
    }
    check_original_engine_entry(deadline, continuous)?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: fd is still held by original.writable_input and F_ADD_SEALS
    // takes these seal flags as an integer.
    if unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error());
    }
    original.input = Some(File::open(format!("/proc/self/fd/{fd}"))?);
    close_request_file(
        &mut original.writable_input,
        &mut original.native.close_uncertain,
    )
}

struct BoundedRequest<'a> {
    file: &'a mut File,
    bytes_remaining: usize,
    deadline: Instant,
    continuous: Option<&'a crate::cluster::clock::ContinuousDeadline>,
}

impl Write for BoundedRequest<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.bytes_remaining {
            return Err(invalid_worker_frame());
        }
        check_original_engine_entry(self.deadline, self.continuous)?;
        let written = self.file.write(&bytes[..bytes.len().min(64 * 1024)])?;
        self.bytes_remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub(super) async fn read_bounded_reply(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    expected_magic: [u8; 4],
    max_reply_bytes: usize,
) -> io::Result<Vec<u8>> {
    let mut header = [0; 8];
    reader.read_exact(&mut header).await?;
    let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if header[..4] != expected_magic || size == 0 || size > max_reply_bytes {
        return Err(invalid_worker_frame());
    }
    let mut body = Vec::new();
    body.try_reserve_exact(size).map_err(io::Error::other)?;
    if body.capacity() > max_reply_bytes {
        return Err(invalid_worker_frame());
    }
    body.resize(size, 0);
    reader.read_exact(&mut body).await?;
    Ok(body)
}

pub(super) fn invalid_worker_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid original planner frame")
}
