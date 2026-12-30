//! Which step a shared Start stopped at, and why, in this receiver's own
//! closed words. The start owner moves one cursor through
//! [`ReceiverStartStep`]; a failure names only its [`ReceiverStartReason`],
//! so no step can fail without both reaching the log and the viewer's answer.
use super::shared_receiver_playback::ReceiverStartError;
use crate::sharing_client::PeerError;

/// The ordered steps of one shared Start, from registration to the accepted
/// response writer. The owner sets each before its first fallible act.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReceiverStartStep {
    #[default]
    Registered,
    Authority,
    RequestClaim,
    OwnerAssignment,
    Activation,
    /// Everything before the first Start byte: this server's own checks and
    /// the Source handshake.
    SourceConnect,
    /// The dispatch is retained: a Start may have reached the Source.
    SourceExchange,
    Presentation,
    CapabilitySeal,
    SourceStatus,
    Projection,
    Attachment,
    Publication,
    DeliveryGrant,
    /// Published; the owner now only renews.
    Published,
    ResponseAttachment,
    ResponseSourceStatus,
    ResponseRecheck,
    ResponseIngress,
    ResponseClaim,
}
impl ReceiverStartStep {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 20] = [
        Self::Registered,
        Self::Authority,
        Self::RequestClaim,
        Self::OwnerAssignment,
        Self::Activation,
        Self::SourceConnect,
        Self::SourceExchange,
        Self::Presentation,
        Self::CapabilitySeal,
        Self::SourceStatus,
        Self::Projection,
        Self::Attachment,
        Self::Publication,
        Self::DeliveryGrant,
        Self::Published,
        Self::ResponseAttachment,
        Self::ResponseSourceStatus,
        Self::ResponseRecheck,
        Self::ResponseIngress,
        Self::ResponseClaim,
    ];
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::Authority => "authority",
            Self::RequestClaim => "request_claim",
            Self::OwnerAssignment => "owner_assignment",
            Self::Activation => "activation",
            Self::SourceConnect => "source_connect",
            Self::SourceExchange => "source_exchange",
            Self::Presentation => "presentation",
            Self::CapabilitySeal => "capability_seal",
            Self::SourceStatus => "source_status",
            Self::Projection => "projection",
            Self::Attachment => "attachment",
            Self::Publication => "publication",
            Self::DeliveryGrant => "delivery_grant",
            Self::Published => "published",
            Self::ResponseAttachment => "response_attachment",
            Self::ResponseSourceStatus => "response_source_status",
            Self::ResponseRecheck => "response_recheck",
            Self::ResponseIngress => "response_ingress",
            Self::ResponseClaim => "response_claim",
        }
    }
}

/// Why a step failed. Like every other refusal of a published session, each
/// is affirmative: `ReceiverStartError::Unknown` and `PeerUnavailable` stay
/// the only outages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiverStartReason {
    /// This server's store could not answer.
    StoreUnavailable,
    /// The login, viewer, import or assignment this Start rests on is gone.
    AuthorityAbsent,
    /// The store answered, and refused this exact owner's write.
    WriteRefused,
    /// This request already ran here and retired.
    RequestSettled,
    /// The durable row for this request belongs to another attempt.
    RequestClaimed,
    /// A stored row no longer names what this owner received.
    BindingMismatch,
    /// This server could not write or read its own sealed or JSON record.
    RecordInvalid,
    /// The Source answered a presentation this viewer did not ask for or
    /// cannot show.
    PresentationMismatch,
    SourceHandleAbsent,
    SourceAnswerInvalid,
    SourceIdentityMismatch,
    SourceProtocolUnsupported,
    SourceAuthentication,
    /// The Source answered this status, with its closed code and stage.
    SourceFailed {
        status: u16,
        code: &'static str,
        stage: Option<&'static str>,
    },
    /// The attempt ended before it was ready.
    Stopped,
    /// A custody exchange ended without a confirming answer.
    Unconfirmed,
}
impl ReceiverStartReason {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 16] = [
        Self::StoreUnavailable,
        Self::AuthorityAbsent,
        Self::WriteRefused,
        Self::RequestSettled,
        Self::RequestClaimed,
        Self::BindingMismatch,
        Self::RecordInvalid,
        Self::PresentationMismatch,
        Self::SourceHandleAbsent,
        Self::SourceAnswerInvalid,
        Self::SourceIdentityMismatch,
        Self::SourceProtocolUnsupported,
        Self::SourceAuthentication,
        Self::SourceFailed {
            status: 503,
            code: "sharing_start_unresolved",
            stage: Some("activation_write"),
        },
        Self::Stopped,
        Self::Unconfirmed,
    ];
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::StoreUnavailable => "store_unavailable",
            Self::AuthorityAbsent => "authority_absent",
            Self::WriteRefused => "write_refused",
            Self::RequestSettled => "request_settled",
            Self::RequestClaimed => "request_claimed",
            Self::BindingMismatch => "binding_mismatch",
            Self::RecordInvalid => "record_invalid",
            Self::PresentationMismatch => "presentation_mismatch",
            Self::SourceHandleAbsent => "source_handle_absent",
            Self::SourceAnswerInvalid => "source_answer_invalid",
            Self::SourceIdentityMismatch => "source_identity_mismatch",
            Self::SourceProtocolUnsupported => "source_protocol_unsupported",
            Self::SourceAuthentication => "source_authentication",
            Self::SourceFailed { .. } => "source_failed",
            Self::Stopped => "stopped",
            Self::Unconfirmed => "unconfirmed",
        }
    }
    /// Whose failure it is, as the viewer is told it.
    pub(crate) fn viewer_code(self) -> &'static str {
        match self {
            Self::StoreUnavailable
            | Self::AuthorityAbsent
            | Self::WriteRefused
            | Self::RequestClaimed
            | Self::BindingMismatch
            | Self::RecordInvalid
            | Self::SourceHandleAbsent
            | Self::Unconfirmed => "sharing_start_receiver_refused",
            Self::PresentationMismatch
            | Self::SourceAnswerInvalid
            | Self::SourceIdentityMismatch
            | Self::SourceProtocolUnsupported
            | Self::SourceAuthentication => "sharing_start_source_invalid",
            Self::SourceFailed { .. } => "sharing_start_source_failed",
            Self::RequestSettled | Self::Stopped => "sharing_start_stopped",
        }
    }
}
impl From<ReceiverStartReason> for ReceiverStartError {
    fn from(reason: ReceiverStartReason) -> Self {
        Self::Refused(reason)
    }
}

/// A failure to start at the Source: this server's own check before the
/// send, or the peer exchange. Kept apart so a local store or authority
/// failure is never told as the sharing host's.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ReceiverSourceStartError {
    Local(ReceiverStartReason),
    Peer(PeerError),
}
impl From<PeerError> for ReceiverSourceStartError {
    fn from(error: PeerError) -> Self {
        Self::Peer(error)
    }
}
impl From<ReceiverStartReason> for ReceiverSourceStartError {
    fn from(reason: ReceiverStartReason) -> Self {
        Self::Local(reason)
    }
}

/// A Source that could not be reached or was busy is unavailable, not a
/// refusal; anything the Source affirmatively answered is a refusal, named.
pub(crate) fn peer_failure(error: PeerError) -> ReceiverStartError {
    use ReceiverStartReason as Reason;
    let reason = match error {
        // A Source this server reads directly is a Plex import, which never
        // starts here; failing to read one is an outage like any other.
        PeerError::Unavailable | PeerError::Busy { .. } | PeerError::DirectSourceFailed { .. } => {
            return ReceiverStartError::PeerUnavailable
        }
        // Start-only answers: the Start owner decides them before it asks here.
        PeerError::StartNotPrepared { .. } => Reason::SourceFailed {
            status: 503,
            code: crate::sharing_client::StartRetryCode::SourceNotPrepared.as_str(),
            stage: None,
        },
        PeerError::StartNotYet { .. } => Reason::SourceFailed {
            status: 503,
            code: crate::sharing_client::StartRetryCode::StartupTimeout.as_str(),
            stage: None,
        },
        PeerError::IdentityMismatch => Reason::SourceIdentityMismatch,
        PeerError::ProtocolUnsupported => Reason::SourceProtocolUnsupported,
        PeerError::Authentication => Reason::SourceAuthentication,
        // Only a Plex catalogue read answers this, and no Plex import starts
        // here: the viewer's own Plex account is what is missing.
        PeerError::ViewerAccount(_) => Reason::AuthorityAbsent,
        PeerError::InvalidResponse => Reason::SourceAnswerInvalid,
        PeerError::Rejected(status) => Reason::SourceFailed {
            status: status.as_u16(),
            code: crate::sharing::start_decode::SOURCE_START_UNRECOGNIZED,
            stage: None,
        },
        PeerError::SourceFailed {
            status,
            code,
            stage,
        } => Reason::SourceFailed {
            status: status.as_u16(),
            code,
            stage,
        },
        PeerError::SourceRefused { code, stage } => Reason::SourceFailed {
            status: 422,
            code,
            stage,
        },
        PeerError::DolbyVisionUnsupported => Reason::SourceFailed {
            status: 422,
            code: crate::sharing::start_decode::SHARING_START_DOLBY_VISION_UNSUPPORTED,
            stage: None,
        },
    };
    ReceiverStartError::Refused(reason)
}

impl ReceiverStartError {
    /// This failure as a Start's result. The shared session helpers answer
    /// in terms a live session needs (unknown, ending, unresolved); a Start
    /// that ended on one says which, and never "unresolved".
    pub(crate) fn as_start_result(self) -> Self {
        match self {
            Self::Unknown => Self::Refused(ReceiverStartReason::StoreUnavailable),
            Self::Ending => Self::Refused(ReceiverStartReason::Stopped),
            Self::Unresolved => Self::Refused(ReceiverStartReason::Unconfirmed),
            other => other,
        }
    }
    /// The closed word the log and the viewer's answer carry for this.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Refused(reason) => reason.name(),
            Self::Unavailable => "unavailable",
            Self::Capacity => "capacity",
            Self::Conflict => "conflict",
            Self::Unresolved => ReceiverStartReason::Unconfirmed.name(),
            Self::Unknown => ReceiverStartReason::StoreUnavailable.name(),
            Self::PeerUnavailable => "source_unavailable",
            Self::Ending => ReceiverStartReason::Stopped.name(),
            Self::Deadline => "deadline",
            Self::Unsupported => "unsupported",
            Self::DolbyVisionUnsupported => "dolby_vision_unsupported",
            Self::SourceRefused(code) => code,
            Self::NotYet(retry) => retry.code.as_str(),
            Self::ResourceBusy { .. } => "resource_busy",
        }
    }
}
