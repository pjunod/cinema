use axum::body::Body;
use axum::response::Response;

/// Keep the original egress owner through both body polling and any frames
/// handed to the HTTP connection before cancellation or end-of-stream.
pub(crate) fn protect_body<L: Clone + Send + Sync + Unpin + 'static>(
    response: Response,
    lane: L,
) -> Response {
    response.map(|body| Body::new(ProtectedBody { body, lane }))
}

struct ProtectedBody<L> {
    body: Body,
    lane: L,
}

struct ProtectedFrame<L> {
    bytes: bytes::Bytes,
    _lane: L,
}

impl<L> AsRef<[u8]> for ProtectedFrame<L> {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl<L: Clone + Send + Sync + Unpin + 'static> http_body::Body for ProtectedBody<L> {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let frame = std::pin::Pin::new(&mut self.body).poll_frame(cx);
        match frame {
            std::task::Poll::Ready(Some(Ok(frame))) => std::task::Poll::Ready(Some(Ok(frame
                .map_data(|bytes| {
                    bytes::Bytes::from_owner(ProtectedFrame {
                        bytes,
                        _lane: self.lane.clone(),
                    })
                })))),
            other => other,
        }
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.body.size_hint()
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
}

/// The original lifetimes that follow a relayed response on this node.
#[derive(Clone, Default)]
pub(crate) struct RelayLifetime {
    restart: Option<std::sync::Arc<plurxd_cluster::serving_fence::RestartAdmission>>,
    #[cfg(target_os = "linux")]
    playback: Option<std::sync::Arc<crate::admission::ProtectedPlaybackLane>>,
}

impl RelayLifetime {
    pub(crate) fn new(
        restart: Option<std::sync::Arc<plurxd_cluster::serving_fence::RestartAdmission>>,
        #[cfg(target_os = "linux")] playback: Option<
            std::sync::Arc<crate::admission::ProtectedPlaybackLane>,
        >,
    ) -> Self {
        Self {
            restart,
            #[cfg(target_os = "linux")]
            playback,
        }
    }

    pub(crate) fn is_owned(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.playback.is_some() {
            return true;
        }
        self.restart.is_some()
    }

    pub(crate) fn protect(self, response: Response) -> Response {
        if self.restart.is_some() {
            return protect_body(response, self);
        }
        #[cfg(target_os = "linux")]
        if let Some(lane) = self.playback {
            return protect_body(response, lane);
        }
        response
    }
}

/// One actual lane spans its original native owner and the work it spawned.
#[cfg(target_os = "linux")]
pub(crate) struct ProtectedOriginalWork {
    lane: crate::admission::ProtectedPlaybackLane,
    native_possible: std::sync::atomic::AtomicBool,
    uncertain_helper: std::sync::atomic::AtomicBool,
}

#[cfg(target_os = "linux")]
impl ProtectedOriginalWork {
    pub(crate) fn new(lane: crate::admission::ProtectedPlaybackLane) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            lane,
            native_possible: std::sync::atomic::AtomicBool::new(false),
            uncertain_helper: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(crate) fn track_original(&self, possible: bool) {
        self.native_possible
            .store(possible, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
impl plurx_core::process::bounded::OriginalWorkKeeper for ProtectedOriginalWork {
    fn retain_uncertainty(&self, _reason: plurx_core::process::bounded::OriginalWorkUncertainty) {
        self.uncertain_helper
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn requires_group_quiescence(&self) -> bool {
        true
    }
}

#[cfg(target_os = "linux")]
impl Drop for ProtectedOriginalWork {
    fn drop(&mut self) {
        if *self.native_possible.get_mut() || *self.uncertain_helper.get_mut() {
            self.lane.arm_physical();
        }
    }
}
