//! Opaque response ownership for local and counted finite VOD files.
use bytes::Bytes;
use futures_util::Stream;
#[cfg(target_os = "linux")]
use plurx_core::adaptive_resources::runtime::copy_vod::{CopyFile, CopyOutput};
#[cfg(unix)]
use plurx_core::adaptive_resources::runtime::finite_vod::{
    FiniteFile, FiniteOutput, FiniteReader, FiniteResponseBuffer, FiniteVodError,
};
use std::fmt;
use std::io;
use std::pin::Pin;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub(crate) type MediaByteStream = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

/// Buffered bytes retain their original allocation owner through inspection
/// and the final HTTP body. Finite bytes have no uncounted Vec escape.
pub(crate) enum ReadyBytes {
    Local(Vec<u8>),
    #[cfg(unix)]
    Finite(FiniteResponseBuffer),
}
impl std::ops::Deref for ReadyBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Local(bytes) => bytes,
            #[cfg(unix)]
            Self::Finite(bytes) => bytes,
        }
    }
}
impl std::ops::DerefMut for ReadyBytes {
    fn deref_mut(&mut self) -> &mut [u8] {
        match self {
            Self::Local(bytes) => bytes,
            #[cfg(unix)]
            Self::Finite(bytes) => bytes,
        }
    }
}
impl AsRef<[u8]> for ReadyBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}
impl fmt::Debug for ReadyBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadyBytes")
            .field("len", &self.len())
            .finish()
    }
}
impl<T: AsRef<[u8]>> PartialEq<T> for ReadyBytes {
    fn eq(&self, other: &T) -> bool {
        self.as_ref() == other.as_ref()
    }
}
impl ReadyBytes {
    pub(crate) fn as_local_mut(&mut self) -> Option<&mut Vec<u8>> {
        match self {
            Self::Local(bytes) => Some(bytes),
            #[cfg(unix)]
            Self::Finite(_) => None,
        }
    }
    #[cfg(unix)]
    pub(crate) fn reserve_metadata_workspace(
        &self,
        bytes: usize,
    ) -> io::Result<
        Option<plurx_core::adaptive_resources::runtime::finite_vod::FiniteResponseWorkspace>,
    > {
        match self {
            Self::Local(_) => Ok(None),
            Self::Finite(payload) => payload.reserve_metadata_workspace(bytes).map(Some),
        }
    }
    pub(crate) fn into_bytes(self) -> Bytes {
        match self {
            Self::Local(bytes) => Bytes::from(bytes),
            #[cfg(unix)]
            Self::Finite(bytes) => Bytes::from_owner(bytes),
        }
    }
}
impl From<ReadyBytes> for Bytes {
    fn from(value: ReadyBytes) -> Self {
        value.into_bytes()
    }
}

/// A selected response object. The finite variant retains only a counted
/// selection and file key; it never exports the native file or its payload.
pub(crate) enum ReadyFile {
    Local(tokio::fs::File),
    #[cfg(unix)]
    Finite {
        output: FiniteOutput,
        file: FiniteFile,
        len: u64,
    },
    #[cfg(target_os = "linux")]
    Copy {
        output: CopyOutput,
        file: CopyFile,
        len: u64,
    },
}

impl fmt::Debug for ReadyFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(_) => formatter.write_str("ReadyFile::Local(..)"),
            #[cfg(unix)]
            Self::Finite { len, .. } => formatter
                .debug_struct("ReadyFile::Finite")
                .field("len", len)
                .finish_non_exhaustive(),
            #[cfg(target_os = "linux")]
            Self::Copy { len, .. } => formatter
                .debug_struct("ReadyFile::Copy")
                .field("len", len)
                .finish_non_exhaustive(),
        }
    }
}

impl From<tokio::fs::File> for ReadyFile {
    fn from(file: tokio::fs::File) -> Self {
        Self::Local(file)
    }
}

impl ReadyFile {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn length(&self) -> io::Result<u64> {
        match self {
            Self::Local(file) => Ok(file.metadata().await?.len()),
            #[cfg(unix)]
            Self::Finite { len, .. } => Ok(*len),
            #[cfg(target_os = "linux")]
            Self::Copy { len, .. } => Ok(*len),
        }
    }
    pub(crate) async fn read_all_bounded(
        &mut self,
        limit: u64,
        deadline: Instant,
    ) -> io::Result<ReadyBytes> {
        let len = match self {
            Self::Local(file) => timeout(deadline, file.metadata()).await??.len(),
            #[cfg(unix)]
            Self::Finite { len, .. } => *len,
            #[cfg(target_os = "linux")]
            Self::Copy { len, .. } => *len,
        };
        if len > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response exceeds bounded read limit",
            ));
        }
        let size = usize::try_from(len).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "response length is not addressable",
            )
        })?;
        match self {
            Self::Local(file) => {
                timeout(deadline, file.seek(std::io::SeekFrom::Start(0))).await??;
                let mut bytes = vec![0; size];
                timeout(deadline, file.read_exact(&mut bytes)).await??;
                Ok(ReadyBytes::Local(bytes))
            }
            #[cfg(unix)]
            Self::Finite { output, file, len } => {
                let buffer = timeout(deadline, output.allocate_response_buffer(size, deadline))
                    .await?
                    .map_err(finite_error)?;
                if *len == 0 {
                    return Ok(ReadyBytes::Finite(buffer));
                }
                let mut reader = timeout(
                    deadline,
                    output.prepare_reader(
                        *file,
                        0,
                        *len,
                        (*len).min(crate::media_sessions::MEDIA_BODY_READ_BUFFER as u64),
                        deadline,
                    ),
                )
                .await?
                .map_err(finite_error)?;
                let result = read_finite_all(&mut reader, buffer, size, deadline).await;
                let closed = reader.close(deadline).await.map_err(finite_error);
                match (result, closed) {
                    (Err(error), _) => Err(error),
                    (Ok(_), Err(error)) => Err(error),
                    (Ok(bytes), Ok(())) => Ok(ReadyBytes::Finite(bytes)),
                }
            }
            #[cfg(target_os = "linux")]
            Self::Copy { output, file, .. } => output
                .read_all_bounded(*file, size, deadline)
                .await
                .map_err(finite_error)?
                .map(ReadyBytes::Finite)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "copy object disappeared")),
        }
    }

    pub(crate) async fn into_range_stream(
        self,
        start: u64,
        end_exclusive: u64,
        chunk_capacity: usize,
        deadline: Instant,
    ) -> io::Result<MediaByteStream> {
        let len = match &self {
            Self::Local(file) => timeout(deadline, file.metadata()).await??.len(),
            #[cfg(unix)]
            Self::Finite { len, .. } => *len,
            #[cfg(target_os = "linux")]
            Self::Copy { len, .. } => *len,
        };
        if start > end_exclusive || end_exclusive > len || chunk_capacity == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid fixed-file range",
            ));
        }
        let chunk_capacity_u64 = u64::try_from(chunk_capacity)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "chunk capacity overflow"))?;
        let remaining = end_exclusive - start;
        if remaining == 0 {
            return Ok(Box::pin(futures_util::stream::empty()));
        }
        let source = match self {
            Self::Local(mut file) => {
                timeout(deadline, file.seek(std::io::SeekFrom::Start(start))).await??;
                RangeSource::Local {
                    file,
                    remaining,
                    deadline,
                }
            }
            #[cfg(unix)]
            Self::Finite { output, file, .. } => {
                let reader = timeout(
                    deadline,
                    output.prepare_reader(file, start, end_exclusive, chunk_capacity_u64, deadline),
                )
                .await?
                .map_err(finite_error)?;
                RangeSource::Finite {
                    reader,
                    remaining,
                    deadline,
                }
            }
            #[cfg(target_os = "linux")]
            Self::Copy { output, file, .. } => {
                let reader = timeout(
                    deadline,
                    output.prepare_reader(file, start, end_exclusive, chunk_capacity_u64, deadline),
                )
                .await?
                .map_err(finite_error)?;
                RangeSource::Finite {
                    reader,
                    remaining,
                    deadline,
                }
            }
        };
        let stream = futures_util::stream::try_unfold(source, move |source| {
            next_range_chunk(source, chunk_capacity_u64)
        });
        Ok(Box::pin(stream))
    }
}

enum RangeSource {
    Local {
        file: tokio::fs::File,
        remaining: u64,
        deadline: Instant,
    },
    #[cfg(unix)]
    Finite {
        reader: FiniteReader,
        remaining: u64,
        deadline: Instant,
    },
}

async fn next_range_chunk(
    source: RangeSource,
    chunk_capacity: u64,
) -> io::Result<Option<(Bytes, RangeSource)>> {
    match source {
        RangeSource::Local {
            mut file,
            mut remaining,
            deadline,
        } => {
            if remaining == 0 {
                return Ok(None);
            }
            // A local object shorter than the promised range still delivers
            // the prefix storage could read; the next poll, finding nothing
            // more, ends the body with the short-read error.
            let count = remaining.min(chunk_capacity) as usize;
            let mut bytes = vec![0; count];
            // A read error after part of the chunk arrived still delivers
            // that part; the absolute deadline and the file resurface the
            // error on the next poll.
            let mut filled = 0;
            while filled < count {
                let read = match timeout(deadline, file.read(&mut bytes[filled..])).await {
                    Ok(Ok(read)) => read,
                    Ok(Err(error)) | Err(error) if filled == 0 => return Err(error),
                    Ok(Err(_)) | Err(_) => break,
                };
                if read == 0 {
                    break;
                }
                filled += read;
            }
            if filled == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "short local range",
                ));
            }
            bytes.truncate(filled);
            remaining -= filled as u64;
            Ok(Some((
                Bytes::from(bytes),
                RangeSource::Local {
                    file,
                    remaining,
                    deadline,
                },
            )))
        }
        #[cfg(unix)]
        RangeSource::Finite {
            reader,
            mut remaining,
            deadline,
        } => {
            let Some(chunk) = reader.next_chunk(deadline).await.map_err(finite_error)? else {
                if remaining != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "short finite range",
                    ));
                }
                return Ok(None);
            };
            let count = chunk.as_ref().len();
            if count == 0 || count as u64 > chunk_capacity || count as u64 > remaining {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid finite chunk length",
                ));
            }
            remaining -= count as u64;
            Ok(Some((
                Bytes::from_owner(chunk),
                RangeSource::Finite {
                    reader,
                    remaining,
                    deadline,
                },
            )))
        }
    }
}

#[cfg(unix)]
async fn read_finite_all(
    reader: &mut FiniteReader,
    mut result: FiniteResponseBuffer,
    size: usize,
    deadline: Instant,
) -> io::Result<FiniteResponseBuffer> {
    while result.len() < size {
        let Some(chunk) = reader.next_chunk(deadline).await.map_err(finite_error)? else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short finite file",
            ));
        };
        let remaining = size - result.len();
        if chunk.as_ref().is_empty() || chunk.as_ref().len() > remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid finite chunk length",
            ));
        }
        result.try_extend_from_slice(chunk.as_ref())?;
    }
    Ok(result)
}

async fn timeout<T>(
    deadline: Instant,
    future: impl std::future::Future<Output = T>,
) -> io::Result<T> {
    tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), future)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "response I/O deadline"))
}

#[cfg(unix)]
fn finite_error(error: FiniteVodError) -> io::Error {
    error.into_io_error()
}
