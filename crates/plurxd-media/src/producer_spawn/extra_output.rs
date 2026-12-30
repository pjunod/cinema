//! A producer's output beyond stdout, on the one transport its platform has.
//!
//! On Unix the child inherits the write end of a pipe at a fixed descriptor
//! and FFmpeg writes `pipe:N`. A Windows child inherits no descriptor but
//! stdio, so there the parent serves a named pipe (`\\.\pipe\…`) that FFmpeg
//! opens as its output file. Either way the caller gets one URL for the argv,
//! one [`Descriptors`](super::Descriptors) registration, and one
//! [`ExtraOutputReader`] that ends when the child closes its end.
//!
//! The named pipe takes one client, local only, that the pipe's owner may
//! open (the daemon's account, or Administrators when it runs elevated), and
//! the reader accepts it only if that client is the child it was made for: the pipe's counterpart of the identity check a Windows path
//! handoff makes. The launch policy
//! never opens it (`source_lifetime::named_pipe_path`), because any open,
//! even a stat, would take its one instance.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, ReadBuf};

#[cfg(windows)]
use std::future::Future;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeServer;

/// A child exits before it opens its output, or its open completes while the
/// exit is seen: wait this long for a connection already made to surface.
#[cfg(windows)]
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(windows)]
const EXIT_POLL: std::time::Duration = std::time::Duration::from_millis(20);

#[cfg(windows)]
type Connecting = Pin<Box<dyn Future<Output = io::Result<NamedPipeServer>> + Send>>;

/// One output stream of a child beyond its stdout, made before the spawn.
pub struct ExtraOutput {
    url: String,
    #[cfg(unix)]
    target: i32,
    #[cfg(unix)]
    reader: std::os::fd::OwnedFd,
    #[cfg(unix)]
    writer: std::os::fd::OwnedFd,
    #[cfg(windows)]
    connecting: Connecting,
}

impl ExtraOutput {
    /// Global FFmpeg options a child writing extra outputs needs, before its
    /// first output. A named pipe is an existing file to FFmpeg, and with
    /// stdin closed its overwrite prompt would read EOF and refuse the
    /// output; `-y` skips the prompt and the existence check, which would
    /// itself open the pipe.
    pub const FFMPEG_GLOBAL_ARGS: &'static [&'static str] =
        if cfg!(windows) { &["-y"] } else { &[] };

    /// Output options FFmpeg needs right before an extra output's URL. Its
    /// file protocol opens an output `O_CREAT | O_TRUNC` by default, which
    /// asks Windows to recreate the file (`CREATE_ALWAYS`); `-truncate 0`
    /// opens the named pipe as it exists (`OPEN_ALWAYS`), the open this
    /// module's tests run on Windows.
    pub const FFMPEG_OUTPUT_ARGS: &'static [&'static str] = if cfg!(windows) {
        &["-truncate", "0"]
    } else {
        &[]
    };

    /// Make the output. `target` is the child descriptor it is written to on
    /// Unix (`pipe:{target}`); a named pipe needs none. On Windows this must
    /// run inside a Tokio runtime, and the pipe's connection is already
    /// awaited when it returns, so a child that opens, writes and closes
    /// before the reader is polled loses nothing.
    pub fn create(target: i32) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let (reader, writer) = std::io::pipe()?;
            Ok(Self {
                url: format!("pipe:{target}"),
                target,
                reader: reader.into(),
                writer: writer.into(),
            })
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::{PipeMode, ServerOptions};
            let _ = target;
            let url = format!(
                r"\\.\pipe\plurx-output-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4().simple()
            );
            let owner_only = OwnerOnly::new()?;
            let mut attributes = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                    as u32,
                lpSecurityDescriptor: owner_only.0,
                bInheritHandle: 0,
            };
            // SAFETY: `attributes` and the descriptor it points at outlive
            // the call, which only reads them.
            let server = unsafe {
                ServerOptions::new()
                    .pipe_mode(PipeMode::Byte)
                    .access_inbound(true)
                    .access_outbound(false)
                    .first_pipe_instance(true)
                    .reject_remote_clients(true)
                    .max_instances(1)
                    .create_with_security_attributes_raw(&url, (&raw mut attributes).cast())
            }?;
            drop(owner_only);
            let mut connecting: Connecting = Box::pin(async move {
                server.connect().await?;
                Ok(server)
            });
            // Issue ConnectNamedPipe now, before any child exists. A client
            // that connects after this is a completed connection however
            // soon it closes; one that closed before it would not be.
            let mut cx = Context::from_waker(std::task::Waker::noop());
            if let Poll::Ready(Err(error)) = connecting.as_mut().poll(&mut cx) {
                return Err(error);
            }
            Ok(Self { url, connecting })
        }
    }

    /// What the child's argv names this output by.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The parent's write end and the child descriptor it becomes.
    #[cfg(unix)]
    pub(super) fn inherited(&self) -> (std::os::fd::RawFd, i32) {
        use std::os::fd::AsRawFd as _;
        (self.writer.as_raw_fd(), self.target)
    }

    /// The reader, once `child` is spawned. Our write end closes here, so
    /// the reader sees EOF when the child closes its copy. On Windows the
    /// reader accepts only a connection from `child`, and fails if `child`
    /// exits without opening the pipe; it watches the child through its own
    /// process handle, never a lookup by id.
    pub fn into_reader(self, child: &tokio::process::Child) -> io::Result<ExtraOutputReader> {
        #[cfg(unix)]
        {
            let _ = child;
            drop(self.writer);
            Ok(ExtraOutputReader {
                inner: Inner::Pipe(tokio::net::unix::pipe::Receiver::from_owned_fd(
                    self.reader,
                )?),
            })
        }
        #[cfg(windows)]
        {
            let (Some(pid), Some(handle)) = (child.id(), child.raw_handle()) else {
                return Err(io::Error::other(
                    "the child was reaped before its output pipe had a reader",
                ));
            };
            // SAFETY: the child's own process handle, open while `child` is
            // borrowed; it is duplicated here, not taken.
            let process = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle) }
                .try_clone_to_owned()?;
            Ok(ExtraOutputReader {
                inner: Inner::Connecting(Box::pin(accept(self.connecting, pid, process))),
            })
        }
    }
}

/// The connection, once the pipe has one from `child` alone.
#[cfg(windows)]
async fn accept(
    mut connecting: Connecting,
    child: u32,
    process: std::os::windows::io::OwnedHandle,
) -> io::Result<NamedPipeServer> {
    let server = tokio::select! {
        biased;
        server = &mut connecting => server?,
        () = exited(process) => match tokio::time::timeout(EXIT_GRACE, &mut connecting).await {
            Ok(server) => server?,
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("child {child} exited without opening its output pipe"),
                ))
            }
        },
    };
    let client = client_process_id(&server)?;
    if client != child {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("process {client} opened the output pipe of child {child}"),
        ));
    }
    Ok(server)
}

#[cfg(windows)]
fn client_process_id(server: &NamedPipeServer) -> io::Result<u32> {
    use std::os::windows::io::AsRawHandle as _;
    let mut pid = 0u32;
    // SAFETY: the handle is the live server end; the call writes one u32.
    let ok = unsafe {
        windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId(
            server.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
            &mut pid,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

/// Resolves when `process` has exited.
#[cfg(windows)]
async fn exited(process: std::os::windows::io::OwnedHandle) {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    // SAFETY: a live process handle we own; a zero wait only polls.
    while unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_TIMEOUT {
        tokio::time::sleep(EXIT_POLL).await;
    }
}

/// A security descriptor whose one entry gives the object's owner full
/// access: the daemon's account, or Administrators when the daemon runs
/// elevated. Other accounts cannot open the pipe, so cannot take its one
/// instance from the child; one that may and does is refused by the PID
/// check, failing only that pass.
#[cfg(windows)]
struct OwnerOnly(windows_sys::Win32::Security::PSECURITY_DESCRIPTOR);

#[cfg(windows)]
impl OwnerOnly {
    fn new() -> io::Result<Self> {
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        // Protected DACL, one ACE: generic all for OWNER RIGHTS.
        let sddl: Vec<u16> = "D:P(A;;GA;;;OW)".encode_utf16().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string; the call writes one pointer we
        // free in Drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }
}

#[cfg(windows)]
impl Drop for OwnerOnly {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW,
        // freed once.
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.0) };
    }
}

/// Reads an [`ExtraOutput`] to the end the child gives it.
pub struct ExtraOutputReader {
    inner: Inner,
}

enum Inner {
    #[cfg(unix)]
    Pipe(tokio::net::unix::pipe::Receiver),
    #[cfg(windows)]
    Connecting(Connecting),
    #[cfg(windows)]
    Pipe(NamedPipeServer),
    #[cfg(windows)]
    Failed,
}

impl AsyncRead for ExtraOutputReader {
    #[cfg(unix)]
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Inner::Pipe(pipe) = &mut self.get_mut().inner;
        Pin::new(pipe).poll_read(cx, buf)
    }

    #[cfg(windows)]
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            match &mut this.inner {
                Inner::Connecting(connecting) => match connecting.as_mut().poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Ok(server)) => this.inner = Inner::Pipe(server),
                    Poll::Ready(Err(error)) => {
                        this.inner = Inner::Failed;
                        return Poll::Ready(Err(error));
                    }
                },
                Inner::Pipe(pipe) => {
                    return match Pin::new(pipe).poll_read(cx, buf) {
                        // The client closed its end: the pipe's EOF.
                        Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
                            Poll::Ready(Ok(()))
                        }
                        other => other,
                    };
                }
                Inner::Failed => {
                    return Poll::Ready(Err(io::Error::other("the output pipe already failed")))
                }
            }
        }
    }
}
