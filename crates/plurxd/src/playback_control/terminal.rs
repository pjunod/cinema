/// Why a session ended for good. Every cause answers 410 and never resurrects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    Deleted,
    Superseded,
    AdminStop,
    Revoked,
    Replaced,
    AuthorityFenced,
    ControlExpired,
    StartupExpired,
    PauseExpired,
}

impl Terminal {
    pub(crate) const fn durable_reason(self) -> &'static str {
        match self {
            Self::Deleted => "deleted",
            Self::Superseded => "superseded",
            Self::AdminStop => "admin_stop",
            Self::Revoked => "revoked",
            Self::Replaced => "replaced",
            Self::AuthorityFenced => "authority_fenced",
            Self::ControlExpired => "control_expired",
            Self::StartupExpired => "startup_expired",
            Self::PauseExpired => "pause_expired",
        }
    }

    pub(crate) const fn control_reason(self) -> &'static str {
        match self {
            Self::Deleted => "released by client",
            Self::Superseded => "superseded by cluster session",
            Self::AdminStop => "stopped by admin",
            Self::Revoked => "credentials revoked",
            Self::Replaced => "file replaced",
            Self::AuthorityFenced => "serving authority lost",
            Self::ControlExpired => "control lease expired",
            Self::StartupExpired => "presentation startup expired",
            Self::PauseExpired => "pause grace expired",
        }
    }

    pub(crate) fn from_durable_reason(reason: Option<&str>) -> Option<Self> {
        match reason {
            Some("deleted") => Some(Self::Deleted),
            Some("superseded") => Some(Self::Superseded),
            Some("admin_stop") => Some(Self::AdminStop),
            Some("revoked") => Some(Self::Revoked),
            Some("replaced") => Some(Self::Replaced),
            Some("authority_fenced") => Some(Self::AuthorityFenced),
            Some("control_expired") => Some(Self::ControlExpired),
            Some("startup_expired") => Some(Self::StartupExpired),
            Some("pause_expired") => Some(Self::PauseExpired),
            _ => None,
        }
    }

    pub(crate) fn from_control_reason(reason: &str) -> Option<Self> {
        [
            Self::Deleted,
            Self::Superseded,
            Self::AdminStop,
            Self::Revoked,
            Self::Replaced,
            Self::AuthorityFenced,
            Self::ControlExpired,
            Self::StartupExpired,
            Self::PauseExpired,
        ]
        .into_iter()
        .find(|terminal| terminal.control_reason() == reason)
    }
}
