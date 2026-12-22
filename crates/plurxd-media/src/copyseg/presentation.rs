//! Rolling HLS layout identity and init object names shared by writers and session owners.

/// The writer's first committed rolling presentation. Split identities are
/// frozen across ownership changes, while media sequence ranges advance.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "layout", rename_all = "snake_case", deny_unknown_fields)]
pub enum RollingHlsLayout {
    FragmentedMuxedV1,
    SplitV1 {
        video: String,
        audio: String,
        audio_index: i64,
    },
}

impl RollingHlsLayout {
    pub fn valid(&self) -> bool {
        fn valid_id(id: &str) -> bool {
            id.len() == 64
                && id
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        }
        match self {
            Self::FragmentedMuxedV1 => true,
            Self::SplitV1 {
                video,
                audio,
                audio_index,
            } => *audio_index >= 0 && video != audio && valid_id(video) && valid_id(audio),
        }
    }

    pub fn split(&self) -> bool {
        matches!(self, Self::SplitV1 { .. })
    }

    pub fn audio_index(&self) -> Option<i64> {
        match self {
            Self::SplitV1 { audio_index, .. } => Some(*audio_index),
            Self::FragmentedMuxedV1 => None,
        }
    }

    pub fn playlist_filename(&self) -> &'static str {
        if self.split() {
            "master.m3u8"
        } else {
            "index.m3u8"
        }
    }
}

/// The fMP4 init object a given ownership generation publishes.
///
/// Epoch 1 — every session that has never been taken over — keeps the
/// historical `init.mp4`, so no existing URL changes meaning. A fenced
/// successor names its own object: §7.3 forbids overwriting an init a client
/// may already have cached, and requires every URI in a newly served playlist
/// to stay retrievable once the old disk is gone.
pub fn init_object_name(owner_epoch: Option<i64>) -> String {
    match owner_epoch {
        Some(epoch) if epoch > 1 => format!("init-e{epoch}.mp4"),
        _ => "init.mp4".to_owned(),
    }
}

/// True for the init object of any generation. Every filename allowlist,
/// codec probe, and Apple tier rewrite compares through this, so a
/// generation-specific init is never mistaken for an arbitrary file.
pub fn is_init_object(name: &str) -> bool {
    if name == "init.mp4" {
        return true;
    }
    name.strip_prefix("init-e")
        .and_then(|rest| rest.strip_suffix(".mp4"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Default)]
pub struct Hdr10Discontinuities {
    first_retained: u64,
    preceding: u64,
    boundaries: std::collections::BTreeSet<u64>,
}

impl Hdr10Discontinuities {
    pub fn set(&mut self, index: u64, boundary: bool) {
        if boundary {
            self.boundaries.insert(index);
        } else {
            self.boundaries.remove(&index);
        }
    }

    pub fn advance(&mut self, first: u64) {
        if first <= self.first_retained || self.preceding == 0 && self.boundaries.is_empty() {
            return;
        }
        self.first_retained = first;
        let remaining = self.boundaries.split_off(&first);
        self.preceding = self.preceding.saturating_add(self.boundaries.len() as u64);
        self.boundaries = remaining;
    }

    pub fn window(&self, first: u64, last: u64) -> Option<(u64, std::collections::BTreeSet<u64>)> {
        if last < first || first < self.first_retained {
            return None;
        }
        let preceding = self
            .preceding
            .checked_add(self.boundaries.range(..first).count() as u64)?;
        let retained = self.boundaries.range(first..=last).copied().collect();
        Some((preceding, retained))
    }
}
