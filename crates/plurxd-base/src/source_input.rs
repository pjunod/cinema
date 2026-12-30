//! Request and transport helpers for a descriptor-bound source bridge.

pub mod file_range;

/// Runtime argv rewriting only. The immutable recipe retains its original
/// path and identity. Only original media inputs are replaced; subtitle and
/// output capabilities remain separate descriptors.
pub fn source_args(
    args: &[String],
    source: &std::path::Path,
    original_descriptors: &[i32],
    url: Option<&str>,
) -> Vec<String> {
    let Some(url) = url else { return args.to_vec() };
    let original = source.to_string_lossy();
    let mut result = args.to_vec();
    for index in 1..result.len() {
        if result[index - 1] == "-i"
            && (result[index] == original
                || original_descriptors.iter().any(|descriptor| {
                    result[index] == format!("/proc/self/fd/{descriptor}")
                        || result[index] == format!("/dev/fd/{descriptor}")
                }))
        {
            result[index] = url.to_owned();
        }
    }
    result
}

/// Blocking host adapters retain only this revocable transport capability.
/// The existing operation owns SourceInput and explicitly joins it after all
/// readers; this value neither owns custody nor starts a cleanup task.
#[cfg(any(target_os = "macos", test, feature = "test-support"))]
#[derive(Clone)]
pub struct SourceInputRangeReader {
    url: String,
    len: u64,
    runtime: tokio::runtime::Handle,
    client: reqwest::Client,
    close: tokio_util::sync::CancellationToken,
}
#[cfg(any(target_os = "macos", test, feature = "test-support"))]
impl SourceInputRangeReader {
    /// Bind the client to the bridge's existing URL and revocation token.
    pub fn new(url: String, len: u64, close: tokio_util::sync::CancellationToken) -> Self {
        Self {
            url,
            len,
            runtime: tokio::runtime::Handle::current(),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .expect("private source HTTP client"),
            close,
        }
    }

    pub fn read_at(
        &self,
        buffer: &mut [u8],
        offset: u64,
        cancelled: &tokio_util::sync::CancellationToken,
    ) -> std::io::Result<usize> {
        use std::io::{Error, ErrorKind};
        if buffer.is_empty() || offset >= self.len {
            return Ok(0);
        }
        let wanted = buffer
            .len()
            .min(256 * 1024)
            .min(usize::try_from(self.len - offset).unwrap_or(usize::MAX));
        let end = offset + wanted as u64 - 1;
        let expected = format!("bytes {offset}-{end}/{}", self.len);
        let bytes=self.runtime.block_on(async {
            let read=async {
                let mut response=self.client.get(&self.url)
                    .header(reqwest::header::RANGE,format!("bytes={offset}-{end}"))
                    .send().await.map_err(|error|Error::other(plurx_core::process::redact_loopback_capabilities(&error.to_string())))?;
                if response.status()!=reqwest::StatusCode::PARTIAL_CONTENT
                    || response.headers().get(reqwest::header::CONTENT_RANGE).and_then(|value|value.to_str().ok())!=Some(expected.as_str())
                    || response.content_length()!=Some(wanted as u64) {
                    return Err(Error::new(ErrorKind::InvalidData,"source capability returned an invalid bounded range"));
                }
                let mut bytes=Vec::with_capacity(wanted);
                while let Some(chunk)=response.chunk().await.map_err(|error|Error::other(plurx_core::process::redact_loopback_capabilities(&error.to_string())))? {
                    if chunk.len()>wanted.saturating_sub(bytes.len()) {return Err(Error::new(ErrorKind::InvalidData,"source capability exceeded range bound"));}
                    bytes.extend_from_slice(&chunk);
                }
                if bytes.len()!=wanted {return Err(Error::new(ErrorKind::UnexpectedEof,"source capability ended before range settled"));}
                Ok(bytes)
            };
            tokio::select! {biased;
                ()=cancelled.cancelled()=>Err(Error::new(ErrorKind::Interrupted,"source range reader cancelled")),
                ()=self.close.cancelled()=>Err(Error::new(ErrorKind::Interrupted,"source input closed")),
                result=read=>result,
            }
        })?;
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}
