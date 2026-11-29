//! The Playback info `HDR10+ metadata` row: whether a title's HDR10+
//! (SMPTE ST 2094-40) dynamic metadata reached the delivered stream, and
//! whether the display says it uses it.
//!
//! Server-written text, like the Dolby Vision metadata row
//! ([`super::dv_provenance`]): clients render each sub-row's text and never
//! re-derive it.
use serde::{Deserialize, Serialize};

/// Longest sub-row text a receiver accepts.
const MAX_ROW_TEXT: usize = 512;

/// One sub-row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hdr10PlusRow {
    /// The metadata is present at this stage.
    pub carried: bool,
    pub text: String,
}

/// The `HDR10+ metadata` row: `Delivered`, then `For the display`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hdr10PlusRows {
    pub delivered: Hdr10PlusRow,
    pub for_display: Hdr10PlusRow,
}

impl Hdr10PlusRows {
    /// Bounded, printable, non-empty texts. A receiver relays rows only when
    /// they hold.
    pub fn is_well_formed(&self) -> bool {
        [&self.delivered.text, &self.for_display.text]
            .iter()
            .all(|text| {
                !text.trim().is_empty()
                    && text.len() <= MAX_ROW_TEXT
                    && !text.chars().any(char::is_control)
            })
    }
}

/// How the delivered stream relates to the file's pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hdr10PlusDelivery {
    /// The file's video bytes, copied or remuxed.
    Copied,
    /// Re-encoded with each picture's message carried from the file.
    ReEncodedCarried,
    /// Re-encoded by a route that cannot carry it.
    ReEncodedNotCarried,
    /// Tone-mapped to SDR, which has no dynamic metadata.
    ToneMappedSdr,
}

/// The row for a title the scan found HDR10+, or `None` for any other.
///
/// `display` is the client's `display.hdr10plus` capability: `Some(true)`
/// when the display says it applies HDR10+, `Some(false)` when it says it
/// does not, `None` when the client cannot ask.
pub fn hdr10plus_rows(
    title_is_hdr10plus: bool,
    delivery: Hdr10PlusDelivery,
    display: Option<bool>,
) -> Option<Hdr10PlusRows> {
    if !title_is_hdr10plus {
        return None;
    }
    let (carried, delivered) = match delivery {
        Hdr10PlusDelivery::Copied => (true, "Copied from the file, unchanged"),
        Hdr10PlusDelivery::ReEncodedCarried => (
            true,
            "Re-encoded; each picture's metadata copied from the file into it",
        ),
        Hdr10PlusDelivery::ReEncodedNotCarried => (
            false,
            "Not carried: this re-encode cannot carry it, so the stream is static HDR10",
        ),
        Hdr10PlusDelivery::ToneMappedSdr => (
            false,
            "Not carried: the picture is tone-mapped to SDR, which has no dynamic metadata",
        ),
    };
    let for_display = match (carried, display) {
        (false, _) => Hdr10PlusRow {
            carried: false,
            text: "None reaches the display".into(),
        },
        (true, Some(true)) => Hdr10PlusRow {
            carried: true,
            text: "This display reports HDR10+ support and can use it".into(),
        },
        (true, Some(false)) => Hdr10PlusRow {
            carried: false,
            text: "This display does not report HDR10+; it uses the static HDR10 metadata".into(),
        },
        (true, None) => Hdr10PlusRow {
            carried: false,
            text: "Unknown: this player cannot ask its display about HDR10+".into(),
        },
    };
    Some(Hdr10PlusRows {
        delivered: Hdr10PlusRow {
            carried,
            text: delivered.into(),
        },
        for_display,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_hdr10plus_title_has_the_row() {
        assert!(hdr10plus_rows(false, Hdr10PlusDelivery::Copied, Some(true)).is_none());
    }

    #[test]
    fn the_display_line_is_claimed_only_when_metadata_reaches_it() {
        let copied = hdr10plus_rows(true, Hdr10PlusDelivery::Copied, Some(true)).expect("row");
        assert!(copied.delivered.carried && copied.for_display.carried);
        assert!(copied.is_well_formed());

        let unknown = hdr10plus_rows(true, Hdr10PlusDelivery::ReEncodedCarried, None).expect("row");
        assert!(unknown.delivered.carried && !unknown.for_display.carried);
        assert!(unknown.for_display.text.starts_with("Unknown"));

        for delivery in [
            Hdr10PlusDelivery::ReEncodedNotCarried,
            Hdr10PlusDelivery::ToneMappedSdr,
        ] {
            let lost = hdr10plus_rows(true, delivery, Some(true)).expect("row");
            assert!(!lost.delivered.carried && !lost.for_display.carried);
            assert!(lost.delivered.text.starts_with("Not carried"));
            assert!(lost.is_well_formed());
        }
    }

    #[test]
    fn an_ill_formed_relayed_row_is_detected() {
        let mut rows = hdr10plus_rows(true, Hdr10PlusDelivery::Copied, None).expect("row");
        rows.delivered.text = "bad\ntext".into();
        assert!(!rows.is_well_formed());
    }
}
