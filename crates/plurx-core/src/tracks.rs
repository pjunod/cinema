//! Default audio/subtitle track selection.
//!
//! Two forces pick the defaults, in order:
//! 1. **Anime dual-audio** (REQ-SUB-2, `prefer_original`): original (usually
//!    Japanese) audio paired with full subtitles in the preferred subtitle
//!    language — never the English dub. Subs are the point here, so the
//!    subtitle mode is ignored on this path.
//! 2. **Server-wide language preferences** (Settings → Playback defaults):
//!    prefer the configured audio language when the file carries it, and
//!    auto-select subtitles per the configured mode — `Auto` shows full subs
//!    only when the chosen audio isn't the preferred subtitle language
//!    (foreign audio → subs on), `Always` always picks one, `Off` selects
//!    none. Forced-only overlay subs remain the floor everywhere.
//!
//! Pure functions, shared by the transcode pipeline (burn-in choice) and the
//! `/decision` endpoint (the clients' default-track flags).

use crate::domain::{AudioStream, SubtitleStream};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackSelection {
    /// Index among audio streams to play by default.
    pub audio_index: Option<i64>,
    /// Index among subtitle streams to show/burn by default.
    pub subtitle_index: Option<i64>,
}

/// When subtitles auto-select.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SubMode {
    /// Only when the audio playing isn't the preferred subtitle language.
    #[default]
    Auto,
    Always,
    Off,
}

impl SubMode {
    pub fn parse(s: &str) -> SubMode {
        match s {
            "always" => SubMode::Always,
            "off" => SubMode::Off,
            _ => SubMode::Auto,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            SubMode::Auto => "auto",
            SubMode::Always => "always",
            SubMode::Off => "off",
        }
    }
}

/// Server-wide playback language preferences. Defaults to English/English/Auto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangPrefs {
    /// ISO 639 code, e.g. "eng".
    pub audio_lang: String,
    pub sub_lang: String,
    pub sub_mode: SubMode,
}

impl Default for LangPrefs {
    fn default() -> Self {
        LangPrefs {
            audio_lang: "eng".into(),
            sub_lang: "eng".into(),
            sub_mode: SubMode::Auto,
        }
    }
}

/// ISO 639-1 / 639-2/B / 639-2/T spellings that mean the same language, so a
/// file tagged "de" matches a preference of "ger". First entry per group is
/// the canonical settings value.
const LANG_ALIASES: &[&[&str]] = &[
    &["eng", "en"],
    &["jpn", "ja", "jp"],
    &["spa", "es"],
    &["fre", "fra", "fr"],
    &["ger", "deu", "de"],
    &["ita", "it"],
    &["por", "pt"],
    &["rus", "ru"],
    &["kor", "ko"],
    &["chi", "zho", "zh"],
    &["hin", "hi"],
    &["ara", "ar"],
    &["nld", "dut", "nl"],
    &["swe", "sv"],
    &["pol", "pl"],
    &["nor", "nob", "no"],
    &["dan", "da"],
    &["fin", "fi"],
    &["tur", "tr"],
    &["tha", "th"],
    &["vie", "vi"],
    &["ukr", "uk"],
    &["ces", "cze", "cs"],
    &["ell", "gre", "el"],
    &["heb", "he"],
    &["hun", "hu"],
    &["ron", "rum", "ro"],
];

/// The BCP-47 subtag for a container's language code — what HLS `LANGUAGE=`
/// and AVFoundation's `extendedLanguageTag` are actually specified in terms of.
///
/// Containers overwhelmingly spell languages in ISO 639-2 ("dut", "cze",
/// "gre", "ita"), which is *not* a BCP-47 tag. Emitting one verbatim in a
/// rendition line defeats every client-side language match, because the
/// viewer's preference arrives as "nl"/"cs"/"el". The mapping deliberately
/// reads [`LANG_ALIASES`] rather than carrying a second, smaller table of its
/// own: that constant is already this project's one record of "these
/// spellings mean the same language", and a duplicate of it is a divergence
/// waiting for the day only one of them learns a new language.
///
/// The group's two-letter member is the BCP-47 tag — taken by *length*, not
/// by position, because the alias groups are ordered by settings canonicality
/// ("jpn", "ja", "jp") and the last entry is not always the standard subtag.
/// An unknown code passes through unchanged: a wrong-looking tag a client can
/// ignore beats inventing one.
pub fn bcp47_tag(code: Option<&str>) -> &str {
    let Some(raw) = code.map(str::trim).filter(|c| !c.is_empty()) else {
        return "und";
    };
    let lower = raw.to_ascii_lowercase();
    LANG_ALIASES
        .iter()
        .find(|group| group.contains(&lower.as_str()))
        .and_then(|group| group.iter().find(|entry| entry.len() == 2).copied())
        .unwrap_or(raw)
}

/// The display name of a container's language code, for rendition names.
///
/// Kept in step with [`LANG_ALIASES`], which [`bcp47_tag`] reads, so a
/// language that matches never renders as a bare three-letter code. An
/// unknown code comes back as its tag rather than a guess, and no code at
/// all comes back as `und`.
pub fn language_name(code: Option<&str>) -> &str {
    match bcp47_tag(code) {
        "en" => "English",
        "it" => "Italian",
        "ja" => "Japanese",
        "es" => "Spanish",
        "fr" => "French",
        "de" => "German",
        "pt" => "Portuguese",
        "ko" => "Korean",
        "zh" => "Chinese",
        "ru" => "Russian",
        "hi" => "Hindi",
        "ar" => "Arabic",
        "nl" => "Dutch",
        "sv" => "Swedish",
        "pl" => "Polish",
        "no" => "Norwegian",
        "da" => "Danish",
        "fi" => "Finnish",
        "tr" => "Turkish",
        "th" => "Thai",
        "vi" => "Vietnamese",
        "uk" => "Ukrainian",
        "cs" => "Czech",
        "el" => "Greek",
        "he" => "Hebrew",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        other => other,
    }
}

/// Does a stream's language tag mean the preferred language?
pub fn lang_matches(code: &Option<String>, pref: &str) -> bool {
    let Some(code) = code else { return false };
    let c = code.to_lowercase();
    let p = pref.to_lowercase();
    if c == p {
        return true;
    }
    LANG_ALIASES
        .iter()
        .any(|group| group.contains(&c.as_str()) && group.contains(&p.as_str()))
}

const JAPANESE: &[&str] = &["jpn", "ja", "jp"];

fn lang_is(code: &Option<String>, targets: &[&str]) -> bool {
    match code {
        Some(c) => {
            let c = c.to_lowercase();
            targets.iter().any(|t| c == *t)
        }
        None => false,
    }
}

/// Whether the shared cold-start policy should prefer original-language audio.
///
/// Today that policy is the dual-audio anime rule: a Japanese track alongside
/// at least one alternative selects Japanese and pairs it with subtitles. Keep
/// the predicate beside [`select_tracks`] so detail responses, `/decision`, and
/// delivery endpoints cannot grow subtly different definitions of "anime
/// original".
pub fn prefers_original_audio(audio: &[AudioStream]) -> bool {
    audio.len() > 1 && audio.iter().any(|track| lang_is(&track.language, JAPANESE))
}

/// How a subtitle codec's cues can reach a viewer at all.
///
/// The single classification every delivery decision reads — the track list,
/// the WebVTT route, the burn plan, translation, the Jellyfin answers and the
/// ride-along store — so no two of them can disagree about one codec.
///
/// The rule for membership is what ffmpeg can actually do with the stream: a
/// codec has a deliverable kind only when ffmpeg carries a built-in decoder
/// for it and that decoder produces text (convertible to WebVTT, burnable
/// with libass) or bitmaps (composited with `overlay`). Everything else — a
/// codec whose decoder is an optional external library, one ffmpeg can only
/// mux, or a name nobody has classified — is [`SubtitleKind::Undeliverable`].
/// The default is a refusal, never "text": the deny-list this replaced
/// defaulted to text, and that is how DVB image subtitles came to be handed
/// to the WebVTT encoder and to libass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleKind {
    /// Converts to a WebVTT rendition without material loss.
    NativeText,
    /// Plain text whose cues extract as WebVTT but which is not published as
    /// an HLS rendition (`mov_text` and the other built-in text decoders).
    Text,
    /// ASS/SSA: text whose authored positioning, typefaces and effects do not
    /// survive WebVTT, so a session burns it with libass.
    StyledText,
    /// Blu-ray Presentation Graphics: a bitmap format that can also be served
    /// through the `pgs-v1` application overlay. The only kind the bounded
    /// SUP parser is ever given.
    Pgs,
    /// Every other image format (VobSub, XSUB, DVB): burn-in only.
    Bitmap,
    /// No route can show it: no built-in decoder, or a codec name this table
    /// does not know. Listed, refused plainly, never offered as text or burn.
    Undeliverable,
}

/// The [`SubtitleKind`] of a scanned codec name, case-insensitively.
///
/// Aliases that clients' track tables accept (`srt`, `vtt`, `pgs`, `tx3g`,
/// `dvbsub`, `cc_dec`) are classified with the names ffprobe reports, so a
/// client and the server never classify one track two ways.
pub fn subtitle_kind(codec: &str) -> SubtitleKind {
    match codec.trim().to_ascii_lowercase().as_str() {
        "subrip" | "srt" | "webvtt" | "vtt" => SubtitleKind::NativeText,
        "ass" | "ssa" => SubtitleKind::StyledText,
        // `eia_608` decodes with ffmpeg's built-in `cc_dec`, which emits text
        // cues; that is what it was treated as before this table existed. No
        // fixture proves it, because ffmpeg has no EIA-608 encoder to author
        // one. Live TV captions have their own path in `live_tv.rs`.
        "mov_text" | "tx3g" | "text" | "eia_608" | "cc_dec" | "microdvd" | "jacosub" | "mpl2"
        | "pjs" | "realtext" | "sami" | "stl" | "subviewer" | "subviewer1" | "vplayer" => {
            SubtitleKind::Text
        }
        "hdmv_pgs_subtitle" | "pgssub" | "pgs" => SubtitleKind::Pgs,
        "dvd_subtitle" | "dvdsub" | "xsub" | "dvb_subtitle" | "dvbsub" => SubtitleKind::Bitmap,
        // Named so the decision is visible rather than inherited from the
        // fallthrough: `dvb_teletext` and `arib_caption` decode only through
        // optional external libraries (libzvbi, libaribcaption) and teletext
        // also needs a page choice; `hdmv_text_subtitle` and `ttml` have no
        // ffmpeg decoder; `eia_708` and `ivtv_vbi` are not standalone
        // decodable subtitle streams.
        "dvb_teletext" | "arib_caption" | "hdmv_text_subtitle" | "ttml" | "eia_708"
        | "ivtv_vbi" => SubtitleKind::Undeliverable,
        _ => SubtitleKind::Undeliverable,
    }
}

/// True for image-based subtitle formats: composited into the picture, or
/// (PGS only, when the overlay is enabled) drawn by the client.
pub fn is_bitmap_subtitle(codec: &str) -> bool {
    matches!(
        subtitle_kind(codec),
        SubtitleKind::Pgs | SubtitleKind::Bitmap
    )
}

/// True for subtitles whose cues are text this server can extract. A WebVTT
/// sidecar, a libass burn and a translation each require this, and only this.
pub fn is_text_subtitle(codec: &str) -> bool {
    matches!(
        subtitle_kind(codec),
        SubtitleKind::NativeText | SubtitleKind::Text | SubtitleKind::StyledText
    )
}

/// True only for Blu-ray Presentation Graphics streams supported by the
/// `pgs-v1` application-overlay contract. Other bitmap formats remain burn-in
/// only; treating every bitmap codec as PGS would hand incompatible input to
/// the bounded SUP parser.
pub fn is_pgs_subtitle(codec: &str) -> bool {
    subtitle_kind(codec) == SubtitleKind::Pgs
}

/// True when an embedded subtitle can be converted losslessly enough to a
/// native HLS WebVTT rendition. ASS/SSA deliberately stay out: their authored
/// positioning, typefaces, and karaoke effects do not survive WebVTT.
pub fn is_native_text_subtitle(codec: &str) -> bool {
    subtitle_kind(codec) == SubtitleKind::NativeText
}

/// Formats which still have to be drawn into the video for Apple HLS clients.
/// That includes bitmap tracks and styled text formats whose presentation
/// would be materially changed by WebVTT conversion. An undeliverable track
/// is not one of them: there is nothing a burn could draw.
pub fn subtitle_requires_burn(codec: &str) -> bool {
    !matches!(
        subtitle_kind(codec),
        SubtitleKind::NativeText | SubtitleKind::Undeliverable
    )
}

/// Whether the server may pick this subtitle **by itself**, as a default the
/// viewer never asked for, and expect the viewer to actually see cues.
///
/// This is the clients' own long-standing veto — *never auto-start a burn for
/// a non-forced track; forced may* — said once, server-side, so the server,
/// the web client, Apple and Android cannot disagree about it. Three routes
/// qualify:
///
/// - a native WebVTT rendition (or sidecar), which costs nothing and changes
///   no pixels;
/// - a PGS track while the application overlay is serving it, which is drawn
///   by the client and likewise changes no video bytes;
/// - a *forced* bitmap track on a delivery that is already SDR, where the
///   burn costs an encode the viewer would otherwise not have paid for but
///   takes no dynamic range away.
///
/// ASS/SSA and `mov_text` are deliberately absent. Their only session-mode
/// route is a burn, and `is_native_text_subtitle` excludes them on purpose
/// (positioning, typefaces, karaoke do not survive WebVTT). They remain
/// perfectly selectable *by hand* — this predicate governs what the server
/// chooses unprompted, not what it will deliver when asked.
///
/// `base_is_hdr` is the grade of the delivery **without** any subtitle burn.
/// It must not be read off a plan that already has the burn applied: that
/// plan is SDR *because of* the burn, and judging the burn by its own effect
/// always says yes.
pub fn deliverable_as_default(
    codec: &str,
    forced: bool,
    overlay_enabled: bool,
    base_is_hdr: bool,
) -> bool {
    is_native_text_subtitle(codec)
        || (overlay_enabled && is_pgs_subtitle(codec))
        || (is_bitmap_subtitle(codec) && forced && !base_is_hdr)
}

fn default_or_first(audio: &[AudioStream]) -> Option<i64> {
    audio
        .iter()
        .find(|a| a.default)
        .or_else(|| audio.first())
        .map(|a| a.index)
}

/// Best full (non-forced) subtitle in a language, falling back to a forced one
/// in that language.
///
/// `eligible` is applied before every `find`, not after the whole rule: a
/// candidate this delivery cannot show is *skipped*, so the next candidate in
/// the same rule still gets its turn. Filtering afterwards would turn "the
/// English SRT is also here" into "no subtitle", which is the defect this
/// parameter exists to fix.
fn sub_in_lang<'a>(
    subs: &'a [SubtitleStream],
    lang: &str,
    eligible: &dyn Fn(&SubtitleStream) -> bool,
) -> Option<&'a SubtitleStream> {
    subs.iter()
        .find(|s| eligible(s) && lang_matches(&s.language, lang) && !s.forced)
        .or_else(|| {
            subs.iter()
                .find(|s| eligible(s) && lang_matches(&s.language, lang))
        })
}

/// The floor: only a forced overlay (or flagged default) in the viewer's
/// language. A mux whose primary language is Italian can flag its Italian
/// forced track as both first and default even while English audio is playing;
/// burning that track is not a harmless fallback, it is the wrong language.
/// Untagged tracks remain eligible because there is no contrary information.
fn forced_or_default(
    subs: &[SubtitleStream],
    lang: &str,
    eligible: &dyn Fn(&SubtitleStream) -> bool,
) -> Option<i64> {
    subs.iter()
        .find(|s| eligible(s) && s.forced && lang_matches(&s.language, lang))
        .or_else(|| {
            subs.iter()
                .find(|s| eligible(s) && s.default && lang_matches(&s.language, lang))
        })
        .or_else(|| {
            subs.iter()
                .find(|s| eligible(s) && s.forced && s.language.is_none())
        })
        .or_else(|| {
            subs.iter()
                .find(|s| eligible(s) && s.default && s.language.is_none())
        })
        .map(|s| s.index)
}

/// Choose default tracks. See the module docs for the rules.
///
/// Every subtitle this picks is deliverable to the viewer by construction —
/// see [`select_tracks_with`], which this calls with "everything is
/// eligible". Callers that know what the delivery can actually show should
/// use that one instead.
pub fn select_tracks(
    audio: &[AudioStream],
    subs: &[SubtitleStream],
    prefer_original: bool,
    prefs: &LangPrefs,
) -> TrackSelection {
    select_tracks_with(audio, subs, prefer_original, prefs, |_| true)
}

/// Choose default tracks, skipping subtitles this delivery cannot show.
///
/// The rules are [`select_tracks`]'s, unchanged. `eligible` answers one
/// question — *if the server picks this track by itself, will the viewer see
/// cues?* — and it is asked before every candidate, in every rule, including
/// the fallbacks. A track that fails it is skipped, never a veto: the next
/// candidate in the same rule is tried, then the next rule, then `None`.
///
/// This exists because selection used to be codec-blind. A Blu-ray remux with
/// a `default`-flagged English PGS track and an English SRT beside it had the
/// PGS stamped as the default; on an HDR base delivery that track can only be
/// shown by an SDR burn the HDR guard then refuses, so the viewer got the
/// refusal notice on the web client and silence on the native ones — for a
/// choice nobody made. `None` is a better answer than an undeliverable
/// default, and the SRT sitting next to it is better than either.
pub fn select_tracks_with(
    audio: &[AudioStream],
    subs: &[SubtitleStream],
    prefer_original: bool,
    prefs: &LangPrefs,
    eligible: impl Fn(&SubtitleStream) -> bool,
) -> TrackSelection {
    let eligible: &dyn Fn(&SubtitleStream) -> bool = &eligible;
    if prefer_original {
        // Prefer Japanese audio; if present, pair it with full subs in the
        // preferred subtitle language (mode is ignored — subs are the point).
        if let Some(jp) = audio.iter().find(|a| lang_is(&a.language, JAPANESE)) {
            let sub = sub_in_lang(subs, &prefs.sub_lang, eligible)
                .or_else(|| subs.iter().find(|s| eligible(s) && s.default))
                .or_else(|| subs.iter().find(|s| eligible(s) && !s.forced))
                .or_else(|| subs.iter().find(|s| eligible(s)));
            return TrackSelection {
                audio_index: Some(jp.index),
                subtitle_index: sub.map(|s| s.index),
            };
        }
        // No Japanese track — fall through to the preference behavior.
    }

    // Audio: the preferred language when the file has it (a preferred-language
    // track that is also the container default wins over an earlier match),
    // otherwise the container's default/first.
    let audio_index = audio
        .iter()
        .find(|a| lang_matches(&a.language, &prefs.audio_lang) && a.default)
        .or_else(|| {
            audio
                .iter()
                .find(|a| lang_matches(&a.language, &prefs.audio_lang))
        })
        .map(|a| a.index)
        .or_else(|| default_or_first(audio));
    let audio_lang = audio_index
        .and_then(|idx| audio.iter().find(|a| a.index == idx))
        .and_then(|a| a.language.clone());

    let subtitle_index = match prefs.sub_mode {
        SubMode::Off => None,
        SubMode::Always => sub_in_lang(subs, &prefs.sub_lang, eligible)
            .map(|s| s.index)
            .or_else(|| {
                subs.iter()
                    .find(|s| eligible(s) && !s.forced)
                    .map(|s| s.index)
            })
            .or_else(|| forced_or_default(subs, &prefs.sub_lang, eligible)),
        SubMode::Auto => {
            if lang_matches(&audio_lang, &prefs.sub_lang) {
                // Audio already speaks the preferred language → overlay only.
                forced_or_default(subs, &prefs.sub_lang, eligible)
            } else {
                // Foreign audio → full subs in the preferred language.
                sub_in_lang(subs, &prefs.sub_lang, eligible)
                    .map(|s| s.index)
                    .or_else(|| forced_or_default(subs, &prefs.sub_lang, eligible))
            }
        }
    };

    TrackSelection {
        audio_index,
        subtitle_index,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(index: i64, lang: &str, default: bool) -> AudioStream {
        AudioStream {
            stream_id: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: None,
            channel_layout: None,
            language: Some(lang.into()),
            title: None,
            default,
        }
    }
    fn sub(index: i64, lang: &str, forced: bool, default: bool) -> SubtitleStream {
        SubtitleStream {
            index,
            codec: "subrip".into(),
            language: Some(lang.into()),
            title: None,
            default,
            forced,
            hearing_impaired: false,
        }
    }
    fn prefs(audio: &str, sub: &str, mode: SubMode) -> LangPrefs {
        LangPrefs {
            audio_lang: audio.into(),
            sub_lang: sub.into(),
            sub_mode: mode,
        }
    }

    #[test]
    fn anime_prefers_japanese_audio_and_preferred_subs() {
        // Track 0 = English dub (default), Track 1 = Japanese.
        let a = vec![audio(0, "eng", true), audio(1, "jpn", false)];
        let s = vec![sub(0, "eng", false, false), sub(1, "eng", true, false)];
        let sel = select_tracks(&a, &s, true, &LangPrefs::default());
        assert_eq!(sel.audio_index, Some(1)); // Japanese, not the default dub
        assert_eq!(sel.subtitle_index, Some(0)); // full English subs, not forced
    }

    #[test]
    fn original_audio_rule_requires_japanese_plus_an_alternative() {
        assert!(!prefers_original_audio(&[]));
        assert!(!prefers_original_audio(&[audio(0, "jpn", true)]));
        assert!(!prefers_original_audio(&[
            audio(0, "eng", true),
            audio(1, "fre", false),
        ]));
        assert!(prefers_original_audio(&[
            audio(0, "eng", true),
            audio(1, "ja", false),
        ]));
    }

    #[test]
    fn anime_without_japanese_falls_back() {
        let a = vec![audio(0, "eng", true)];
        let sel = select_tracks(&a, &[], true, &LangPrefs::default());
        assert_eq!(sel.audio_index, Some(0));
        assert_eq!(sel.subtitle_index, None);
    }

    #[test]
    fn preferred_audio_language_beats_container_default() {
        // French flagged default, but the server prefers English.
        let a = vec![audio(0, "eng", false), audio(1, "fre", true)];
        let s = vec![sub(0, "eng", false, false), sub(1, "eng", true, false)];
        let sel = select_tracks(&a, &s, false, &LangPrefs::default());
        assert_eq!(sel.audio_index, Some(0)); // English wins
        assert_eq!(sel.subtitle_index, Some(1)); // audio = sub lang → forced only
    }

    #[test]
    fn two_letter_tags_match_three_letter_preference() {
        let a = vec![audio(0, "de", true), audio(1, "en", false)];
        let sel = select_tracks(&a, &[], false, &prefs("ger", "eng", SubMode::Auto));
        assert_eq!(sel.audio_index, Some(0));
    }

    #[test]
    fn auto_subs_turn_on_for_foreign_audio() {
        // Only French audio; English subs available → subs auto-select.
        let a = vec![audio(0, "fre", true)];
        let s = vec![sub(0, "fre", false, false), sub(1, "eng", false, false)];
        let sel = select_tracks(&a, &s, false, &LangPrefs::default());
        assert_eq!(sel.audio_index, Some(0));
        assert_eq!(sel.subtitle_index, Some(1)); // full English subs
    }

    #[test]
    fn auto_subs_stay_off_for_preferred_audio() {
        let a = vec![audio(0, "eng", true)];
        let s = vec![sub(0, "eng", false, false)];
        let sel = select_tracks(&a, &s, false, &LangPrefs::default());
        assert_eq!(sel.subtitle_index, None); // no forced subs → nothing
    }

    #[test]
    fn forced_subtitles_follow_the_viewers_language_not_container_order() {
        let a = vec![audio(0, "eng", true)];
        let s = vec![
            sub(0, "ita", true, true),
            sub(1, "ita", false, false),
            sub(2, "eng", true, false),
            sub(3, "eng", false, false),
        ];
        let sel = select_tracks(&a, &s, false, &LangPrefs::default());
        assert_eq!(
            sel.subtitle_index,
            Some(2),
            "the Italian container default must not beat English forced subs"
        );
    }

    #[test]
    fn always_and_off_modes() {
        let a = vec![audio(0, "eng", true)];
        let s = vec![sub(0, "eng", false, false), sub(1, "eng", true, false)];
        let always = select_tracks(&a, &s, false, &prefs("eng", "eng", SubMode::Always));
        assert_eq!(always.subtitle_index, Some(0)); // full sub, even on eng audio
        let off = select_tracks(&a, &s, false, &prefs("eng", "eng", SubMode::Off));
        assert_eq!(off.subtitle_index, None); // even the forced one stays off
    }

    #[test]
    fn no_preference_match_falls_back_to_container_default() {
        let a = vec![audio(0, "fre", false), audio(1, "ita", true)];
        let sel = select_tracks(&a, &[], false, &LangPrefs::default());
        assert_eq!(sel.audio_index, Some(1)); // container default
    }

    #[test]
    fn bitmap_detection() {
        assert!(is_bitmap_subtitle("hdmv_pgs_subtitle"));
        assert!(is_bitmap_subtitle("dvd_subtitle"));
        assert!(!is_bitmap_subtitle("subrip"));
        assert!(!is_bitmap_subtitle("ass"));
        assert!(is_pgs_subtitle("hdmv_pgs_subtitle"));
        assert!(is_pgs_subtitle("PGSSUB"));
        assert!(!is_pgs_subtitle("dvd_subtitle"));
    }

    /// The defect this table exists to prevent: DVB is an image format, and
    /// the deny-list it replaced called it text because it was not listed.
    #[test]
    fn dvb_subtitles_are_burn_only_bitmaps_and_never_pgs() {
        for codec in ["dvb_subtitle", "DVB_SUBTITLE", "dvbsub"] {
            assert_eq!(subtitle_kind(codec), SubtitleKind::Bitmap, "{codec}");
            assert!(is_bitmap_subtitle(codec), "{codec}");
            assert!(!is_text_subtitle(codec), "{codec}");
            assert!(!is_pgs_subtitle(codec), "{codec}");
            assert!(!is_native_text_subtitle(codec), "{codec}");
            assert!(subtitle_requires_burn(codec), "{codec}");
        }
    }

    /// A codec no row classifies is refused, not guessed at.
    #[test]
    fn unclassified_and_undecodable_codecs_are_undeliverable() {
        for codec in [
            "dvb_teletext",
            "arib_caption",
            "hdmv_text_subtitle",
            "ttml",
            "eia_708",
            "ivtv_vbi",
            "unknown",
            "",
            "a_codec_nobody_has_named",
        ] {
            assert_eq!(subtitle_kind(codec), SubtitleKind::Undeliverable, "{codec}");
            assert!(!is_text_subtitle(codec), "{codec}");
            assert!(!is_bitmap_subtitle(codec), "{codec}");
            assert!(!subtitle_requires_burn(codec), "{codec}");
            assert!(!deliverable_as_default(codec, true, true, false), "{codec}");
        }
    }

    /// The kinds the effort promised not to move, pinned codec by codec.
    #[test]
    fn existing_formats_keep_their_delivery() {
        use SubtitleKind::*;
        for (codec, kind) in [
            ("subrip", NativeText),
            ("webvtt", NativeText),
            ("ass", StyledText),
            ("ssa", StyledText),
            ("mov_text", Text),
            ("hdmv_pgs_subtitle", Pgs),
            ("pgssub", Pgs),
            ("dvd_subtitle", Bitmap),
            ("dvdsub", Bitmap),
            ("xsub", Bitmap),
        ] {
            assert_eq!(subtitle_kind(codec), kind, "{codec}");
        }
    }

    /// Every subtitle codec name a client's track table knows has an explicit
    /// row here. The names are read from the clients' own sources rather than
    /// copied, so a client learning a codec the server has not classified
    /// fails this test instead of silently reaching the fallthrough.
    #[test]
    fn every_codec_the_clients_name_has_an_explicit_kind() {
        let names = client_subtitle_codec_names();
        for expected in ["dvb_subtitle", "subrip", "hdmv_pgs_subtitle", "eia_608"] {
            assert!(
                names.iter().any(|name| name == expected),
                "{expected} not parsed"
            );
        }
        let explicit = |codec: &str| {
            // The fallthrough arm and the named undeliverable arm agree on the
            // kind, so "explicit" is checked against the named list.
            subtitle_kind(codec) != SubtitleKind::Undeliverable
                || matches!(
                    codec,
                    "dvb_teletext"
                        | "arib_caption"
                        | "hdmv_text_subtitle"
                        | "ttml"
                        | "eia_708"
                        | "ivtv_vbi"
                )
        };
        let missing: Vec<_> = names.iter().filter(|name| !explicit(name)).collect();
        assert!(
            missing.is_empty(),
            "client codecs with no explicit kind: {missing:?}"
        );
    }

    /// The codec names in the web, Apple and Android subtitle format tables.
    fn client_subtitle_codec_names() -> Vec<String> {
        fn quoted(text: &str) -> Vec<String> {
            text.split('"')
                .skip(1)
                .step_by(2)
                .map(str::to_owned)
                .collect()
        }
        fn region<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
            let from = source
                .find(start)
                .unwrap_or_else(|| panic!("{start} moved"));
            let rest = &source[from..];
            &rest[..rest
                .find(end)
                .unwrap_or_else(|| panic!("{end} after {start}"))]
        }
        let mut names = Vec::new();
        let web = include_str!("../../plurxd/src/web/detail/track-facts.js");
        for entry in region(web, "const SUB_FORMATS={", "};")
            .trim_start_matches("const SUB_FORMATS={")
            .split(',')
        {
            if let Some((key, _)) = entry.split_once(':') {
                names.push(key.trim().to_owned());
            }
        }
        let apple = include_str!("../../../clients/apple/Sources/TrackFacts.swift");
        for line in region(apple, "static func subtitleFormatName", "default:").lines() {
            if let Some((cases, _)) = line.split_once(": return") {
                names.extend(quoted(cases));
            }
        }
        let android = include_str!(
            "../../../clients/android/app/src/main/java/tv/plurx/app/ui/components/TrackFacts.kt"
        );
        for line in region(android, "fun subtitleFormatLabel", "else ->").lines() {
            if let Some((cases, _)) = line.split_once("->") {
                names.extend(quoted(cases));
            }
        }
        names.sort();
        names.dedup();
        names
    }

    #[test]
    fn native_hls_text_and_burn_fallback_are_distinct() {
        for codec in ["subrip", "srt", "webvtt", "VTT"] {
            assert!(is_native_text_subtitle(codec), "{codec}");
            assert!(!subtitle_requires_burn(codec), "{codec}");
        }
        for codec in ["ass", "ssa", "hdmv_pgs_subtitle", "dvd_subtitle"] {
            assert!(!is_native_text_subtitle(codec), "{codec}");
            assert!(subtitle_requires_burn(codec), "{codec}");
        }
    }
    /// A subtitle stream of an arbitrary codec, for the deliverability matrix.
    fn coded(index: i64, codec: &str, lang: &str, forced: bool, default: bool) -> SubtitleStream {
        SubtitleStream {
            index,
            codec: codec.into(),
            language: Some(lang.into()),
            title: None,
            default,
            forced,
            hearing_impaired: false,
        }
    }

    /// The predicate `/decision` hands to [`select_tracks_with`], spelled once
    /// here so the matrix below and the server read the same rule.
    fn eligible_on(overlay: bool, base_is_hdr: bool) -> impl Fn(&SubtitleStream) -> bool {
        move |s: &SubtitleStream| deliverable_as_default(&s.codec, s.forced, overlay, base_is_hdr)
    }

    #[test]
    fn an_hdr_base_never_defaults_a_burn_only_track_when_text_is_beside_it() {
        // The reported defect: a Blu-ray remux whose English PGS carries the
        // container's `default` flag, with a perfectly good English SRT next
        // to it. Codec-blind selection stamped the PGS.
        let a = vec![audio(0, "eng", true)];
        let s = vec![
            coded(0, "hdmv_pgs_subtitle", "eng", false, true),
            coded(1, "subrip", "eng", false, false),
        ];
        let sel = select_tracks_with(
            &a,
            &s,
            false,
            &prefs("eng", "eng", SubMode::Always),
            eligible_on(false, true),
        );
        assert_eq!(
            sel.subtitle_index,
            Some(1),
            "the text track beside the bitmap default is what the viewer can see"
        );
    }

    #[test]
    fn an_hdr_base_with_only_a_forced_bitmap_track_selects_nothing() {
        let a = vec![audio(0, "fre", true)];
        let s = vec![coded(0, "hdmv_pgs_subtitle", "eng", true, false)];
        let sel = select_tracks_with(
            &a,
            &s,
            false,
            &LangPrefs::default(),
            eligible_on(false, true),
        );
        assert_eq!(
            sel.subtitle_index, None,
            "no subtitle beats a notice the viewer never asked for"
        );
    }

    #[test]
    fn an_sdr_base_still_defaults_a_forced_bitmap_track() {
        // The burn costs an encode; it takes no dynamic range away, and a
        // forced track is signage the viewer needs to follow the film.
        let a = vec![audio(0, "fre", true)];
        let s = vec![coded(0, "hdmv_pgs_subtitle", "eng", true, false)];
        let sel = select_tracks_with(
            &a,
            &s,
            false,
            &LangPrefs::default(),
            eligible_on(false, false),
        );
        assert_eq!(sel.subtitle_index, Some(0));
    }

    #[test]
    fn the_overlay_makes_pgs_selectable_again_even_on_hdr() {
        let a = vec![audio(0, "eng", true)];
        let s = vec![coded(0, "hdmv_pgs_subtitle", "eng", false, true)];
        let sel = select_tracks_with(
            &a,
            &s,
            false,
            &prefs("eng", "eng", SubMode::Always),
            eligible_on(true, true),
        );
        assert_eq!(
            sel.subtitle_index,
            Some(0),
            "an overlay draws PGS without touching the video bytes"
        );
        // VobSub is not PGS: the overlay contract does not cover it.
        let vob = vec![coded(0, "dvd_subtitle", "eng", false, true)];
        assert_eq!(
            select_tracks_with(
                &a,
                &vob,
                false,
                &prefs("eng", "eng", SubMode::Always),
                eligible_on(true, true)
            )
            .subtitle_index,
            None
        );
    }

    #[test]
    fn always_mode_with_only_styled_text_selects_nothing() {
        // ASS/SSA carry text but have no rendition route, so the server
        // picking one unprompted can only mean a burn. `Always` has three
        // fallbacks and every one of them must skip it.
        let a = vec![audio(0, "jpn", true)];
        let s = vec![
            coded(0, "ass", "eng", false, true),
            coded(1, "ssa", "jpn", false, false),
        ];
        let sel = select_tracks_with(
            &a,
            &s,
            false,
            &prefs("eng", "eng", SubMode::Always),
            eligible_on(false, false),
        );
        assert_eq!(sel.subtitle_index, None);
    }

    #[test]
    fn anime_original_audio_skips_a_bitmap_default_for_the_text_track() {
        // `prefer_original` has its own four-deep fallback chain, including a
        // bare `subs.first()`. Missing one of them is how this case fails.
        let a = vec![audio(0, "eng", true), audio(1, "jpn", false)];
        let s = vec![
            coded(0, "hdmv_pgs_subtitle", "jpn", false, true),
            coded(1, "subrip", "eng", false, false),
        ];
        let sel = select_tracks_with(
            &a,
            &s,
            true,
            &LangPrefs::default(),
            eligible_on(false, true),
        );
        assert_eq!(sel.audio_index, Some(1));
        assert_eq!(sel.subtitle_index, Some(1));

        // And with nothing deliverable at all, every fallback declines.
        let bitmap_only = vec![coded(0, "hdmv_pgs_subtitle", "jpn", false, true)];
        assert_eq!(
            select_tracks_with(
                &a,
                &bitmap_only,
                true,
                &LangPrefs::default(),
                eligible_on(false, true)
            )
            .subtitle_index,
            None,
            "the prefer_original fallbacks must not readmit what the rules skipped"
        );
    }

    #[test]
    fn eligibility_skips_a_candidate_rather_than_vetoing_its_rule() {
        // Inside one rule: the forced English PGS is the first `forced &&
        // lang` match, and the forced English SRT behind it is the answer.
        let a = vec![audio(0, "eng", true)];
        let s = vec![
            coded(0, "hdmv_pgs_subtitle", "eng", true, false),
            coded(1, "subrip", "eng", true, false),
        ];
        let sel = select_tracks_with(
            &a,
            &s,
            false,
            &LangPrefs::default(),
            eligible_on(false, true),
        );
        assert_eq!(sel.subtitle_index, Some(1));
    }

    #[test]
    fn deliverability_is_the_clients_own_veto_said_once() {
        // Native text: always, regardless of grade or overlay.
        for codec in ["subrip", "srt", "webvtt", "vtt"] {
            for forced in [false, true] {
                for hdr in [false, true] {
                    assert!(deliverable_as_default(codec, forced, false, hdr), "{codec}");
                }
            }
        }
        // Styled text: never, by any route.
        for codec in ["ass", "ssa", "mov_text"] {
            assert!(!deliverable_as_default(codec, true, true, false), "{codec}");
        }
        // Bitmap: overlay any time it is PGS, else forced-and-SDR only.
        assert!(deliverable_as_default(
            "hdmv_pgs_subtitle",
            false,
            true,
            true
        ));
        assert!(!deliverable_as_default("dvd_subtitle", false, true, true));
        assert!(deliverable_as_default("dvd_subtitle", true, false, false));
        assert!(!deliverable_as_default("dvd_subtitle", false, false, false));
        assert!(!deliverable_as_default("dvd_subtitle", true, false, true));
    }

    #[test]
    fn select_tracks_still_admits_everything() {
        // The unfiltered wrapper must keep its existing matrix meaning: a
        // caller with no delivery to judge against changes nothing.
        let a = vec![audio(0, "eng", true)];
        let s = vec![coded(0, "hdmv_pgs_subtitle", "eng", false, true)];
        assert_eq!(
            select_tracks(&a, &s, false, &prefs("eng", "eng", SubMode::Always)).subtitle_index,
            Some(0)
        );
    }

    #[test]
    fn bcp47_tags_come_from_the_alias_table() {
        // ISO 639-2/B is what containers actually write, and it is not a
        // BCP-47 tag — a client matching the viewer's "nl" against "dut"
        // never matches.
        assert_eq!(bcp47_tag(Some("dut")), "nl");
        assert_eq!(bcp47_tag(Some("nld")), "nl");
        assert_eq!(bcp47_tag(Some("cze")), "cs");
        assert_eq!(bcp47_tag(Some("gre")), "el");
        assert_eq!(bcp47_tag(Some("rum")), "ro");
        assert_eq!(bcp47_tag(Some("eng")), "en");
        // Taken by LENGTH, not by position: the Japanese group ends in "jp",
        // which is a country code, not a language subtag.
        assert_eq!(bcp47_tag(Some("jpn")), "ja");
        assert_eq!(bcp47_tag(Some("jp")), "ja");
        // Already a tag, any case.
        assert_eq!(bcp47_tag(Some("EN")), "en");
        // Unknown passes through rather than becoming a guess; absent and
        // blank both mean undetermined.
        assert_eq!(bcp47_tag(Some("xyz")), "xyz");
        assert_eq!(bcp47_tag(None), "und");
        assert_eq!(bcp47_tag(Some("  ")), "und");
    }
}
