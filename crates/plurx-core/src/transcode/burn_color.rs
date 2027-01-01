//! Subtitle colours for a picture encoded as BT.2020/PQ.
//!
//! libass has no notion of a transfer function: it blends the script's RGB
//! code values straight into the frame. Those values are authored as sRGB, so
//! on a PQ frame nominal white lands at the top of the curve, 10,000 nits.
//! Rewriting each colour to the PQ/BT.2020 code value of the same light before
//! libass draws gives the right picture for the price of an ordinary burn;
//! converting a separate full-frame RGBA layer gives the same picture for
//! several times the CPU at 4K.
//!
//! Method: the sRGB EOTF (IEC 61966-2-1), BT.709 to BT.2020 primaries
//! (BT.2087), SDR white at the 203-nit reference level (BT.2408), and the
//! inverse ST 2084 EOTF.

use std::fmt::Write as _;

/// SDR white on an HDR picture: BT.2408's HDR reference white.
pub const REFERENCE_WHITE_NITS: f64 = 203.0;

fn srgb_to_linear(code: u8) -> f64 {
    let value = f64::from(code) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Inverse ST 2084 EOTF: absolute luminance to a 0..=1 signal.
fn pq_signal(nits: f64) -> f64 {
    let y = (nits.max(0.0) / 10_000.0).powf(2610.0 / 16_384.0);
    ((3424.0 / 4096.0 + 2413.0 / 128.0 * y) / (1.0 + 2392.0 / 128.0 * y)).powf(2523.0 / 32.0)
}

/// One sRGB colour as 8-bit full-range PQ/BT.2020 code values.
#[must_use]
pub fn sdr_rgb_to_pq(rgb: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = rgb.map(srgb_to_linear);
    [
        0.627_404 * r + 0.329_283 * g + 0.043_313 * b,
        0.069_097 * r + 0.919_540 * g + 0.011_362 * b,
        0.016_391 * r + 0.088_013 * g + 0.895_595 * b,
    ]
    // The clamp bounds rounding only: each row sums to one, so no SDR colour
    // is brighter than reference white.
    .map(|linear| (pq_signal(linear * REFERENCE_WHITE_NITS) * 255.0).round() as u8)
}

/// Convert ASS's `AABBGGRR`, keeping the transparency byte.
fn convert_abgr(value: u32) -> u32 {
    let [alpha, b, g, r] = value.to_be_bytes();
    let [r, g, b] = sdr_rgb_to_pq([r, g, b]);
    u32::from_be_bytes([alpha, b, g, r])
}

/// Read a number as libass does: blanks, a sign, then digits up to the first
/// character that is not one. Saturates far above 32 bits.
fn leading_number(text: &str, radix: u32) -> i64 {
    let text = text.trim_start();
    let (negative, text) = match text.strip_prefix(['+', '-']) {
        Some(rest) => (text.starts_with('-'), rest),
        None => (false, text),
    };
    let text = match text.get(..2) {
        Some("0x" | "0X") if radix == 16 => &text[2..],
        _ => text,
    };
    let value = text
        .chars()
        .map_while(|c| c.to_digit(radix))
        .fold(0_i64, |value, digit| {
            value
                .saturating_mul(i64::from(radix))
                .saturating_add(i64::from(digit))
        });
    if negative {
        -value
    } else {
        value
    }
}

/// A style-line colour: `&H`/`0x` hexadecimal, or decimal as SSA writes it.
/// libass keeps the low 32 bits and reads anything else as 0.
fn convert_style_colour(field: &str) -> String {
    let text = field.trim();
    let value = match text.get(..2) {
        Some("&H" | "&h" | "0x" | "0X") => leading_number(&text[2..], 16),
        _ => leading_number(text, 10),
    };
    format!("&H{:08X}", convert_abgr((value & 0xFFFF_FFFF) as u32))
}

/// The argument of `\c` or `\1c`..`\4c`. `None` leaves an empty one alone: it
/// resets to the style, which is already converted.
fn convert_tag_colour(argument: &str) -> Option<String> {
    let argument = argument.trim();
    if argument.is_empty() {
        return None;
    }
    // libass clamps a tag's value to a signed 32-bit integer.
    let value = leading_number(argument.trim_start_matches(['&', 'H']), 16)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    Some(format!(
        "&H{:06X}&",
        convert_abgr((value & 0x00FF_FFFF) as u32)
    ))
}

/// Rewrite every colour tag inside one override block, `\t(...)` included.
fn convert_override_block(block: &str, out: &mut String) {
    let mut rest = block;
    while let Some(slash) = rest.find('\\') {
        let after = &rest[slash + 1..];
        let end = after.find(['\\', '(', ')']).unwrap_or(after.len());
        let (tag, mut tail) = after.split_at(end);
        out.push_str(&rest[..=slash]);
        let name = tag.trim_start();
        let argument = name
            .strip_prefix(['1', '2', '3', '4'])
            .unwrap_or(name)
            .strip_prefix('c')
            // `\clip` is the only other tag that starts this way.
            .filter(|_| !name.starts_with("clip"));
        // `\c(&HFFFFFF&)` sets the colour too; its first argument counts.
        let bracketed = argument
            .filter(|argument| argument.trim().is_empty())
            .and_then(|_| tail.strip_prefix('('))
            .map(|inner| {
                let end = inner.find(['\\', ')']).unwrap_or(inner.len());
                let (inner, after) = inner.split_at(end);
                (
                    inner.split(',').next().unwrap_or_default(),
                    after.strip_prefix(')').unwrap_or(after),
                )
            });
        if let Some((_, after)) = bracketed {
            tail = after;
        }
        let colour = bracketed
            .map(|(inner, _)| inner)
            .or(argument)
            .and_then(convert_tag_colour);
        match (argument, colour) {
            (Some(argument), Some(colour)) => {
                out.push_str(&name[..name.len() - argument.len()]);
                out.push_str(&colour);
            }
            _ => out.push_str(tag),
        }
        rest = tail;
    }
    out.push_str(rest);
}

fn convert_event(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(open) = rest.find('{') {
        // An unclosed block is converted too: which of the two a given libass
        // draws is a version detail, and a missed colour is a blinding one.
        let close = rest[open..].find('}').map_or(rest.len(), |at| open + at);
        out.push_str(&rest[..open]);
        convert_override_block(&rest[open..close], out);
        rest = &rest[close..];
    }
    out.push_str(rest);
}

/// Rewrite an ASS or SSA script so libass draws it correctly on a BT.2020/PQ
/// frame.
///
/// Lines are recognised by their own keyword, never by section: libass keeps
/// the current section across a header it does not know and accepts text after
/// one it does, and a style missed over that would draw at 10,000 nits.
#[must_use]
pub fn ass_script_to_pq(script: &str) -> String {
    // Both formats put their four colours here when `Format:` is absent.
    let mut columns = vec![3, 4, 5, 6];
    let mut has_default_style = false;
    let mut out = String::with_capacity(script.len() + 512);
    for line in script.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("ycbcr matrix:") {
            // Replaced below: any other matrix makes FFmpeg convert the
            // colours as if the frame were BT.601 or BT.709.
            continue;
        }
        if let Some(format) = lower.strip_prefix("format:") {
            let names: Vec<&str> = format.split(',').map(str::trim).collect();
            // The events' own `Format:` line describes no style.
            if !names.contains(&"text") {
                columns = (0..names.len())
                    .filter(|index| names[*index].ends_with("colour"))
                    .collect();
            }
            out.push_str(line);
        } else if lower.starts_with("style:") {
            out.push_str("Style: ");
            for (index, field) in trimmed["style:".len()..].split(',').enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if index == 0 {
                    has_default_style |= matches!(field.trim(), "Default" | "*Default");
                }
                if columns.contains(&index) {
                    out.push_str(&convert_style_colour(field));
                } else {
                    out.push_str(field.trim());
                }
            }
        } else if lower.starts_with("dialogue:") {
            convert_event(line, &mut out);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    // `None` means the colours are not pre-distorted for a video matrix, so
    // FFmpeg applies the frame's own.
    let mut converted = String::from("[Script Info]\nYCbCr Matrix: None\n\n");
    if !has_default_style {
        // An event naming a style the script lacks falls back to `Default`,
        // and without one libass supplies its own, in unconverted white.
        let _ = write!(
            converted,
            "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
             OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, \
             Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, \
             Encoding\nStyle: Default,Arial,18,&H{white:08X},&H{white:08X},&H00000000,&H80000000,\
             0,0,0,0,100,100,0,0,1,2,3,2,20,20,20,1\n\n",
            white = convert_abgr(0x00FF_FFFF),
        );
    }
    converted.push_str(&out);
    converted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_colours_land_on_their_published_pq_values() {
        // 203 nits is 58.07% PQ (BT.2408 table 1); 0.5807 * 255 rounds to 148.
        assert_eq!(sdr_rgb_to_pq([255, 255, 255]), [0x94, 0x94, 0x94]);
        assert_eq!(sdr_rgb_to_pq([0, 0, 0]), [0, 0, 0]);
        assert_eq!(sdr_rgb_to_pq([255, 0, 0]), [0x88, 0x53, 0x38]);
        for code in 0..=255 {
            for colour in [[code, 0, 0], [0, code, 0], [0, 0, code], [code; 3]] {
                assert!(sdr_rgb_to_pq(colour).iter().all(|value| *value <= 0x94));
            }
        }
    }

    #[test]
    fn styles_and_every_inline_colour_are_rewritten() {
        let script = "\u{feff}[Script Info]\r\nYCbCr Matrix: TV.709\r\nPlayResX: 640\r\n\
            [V4+ Styles]\r\nFormat: Name, PrimaryColour, Fontname, BackColour\r\n\
            Style: Default,&H40FFFFFF,Arial,&H80000000\r\n[Events]\r\n\
            Dialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,\
            {\\1c&HFFFFFF&\\t(0,100,\\c&H0000FF&)\\clip(0,0,9,9)\\3cFFFFFF\\c\\alpha&H80&}a\\Nb{\\2c&HFFFFFF\r\n";
        let converted = ass_script_to_pq(script);
        assert!(converted.contains("YCbCr Matrix: None"));
        assert!(!converted.contains("TV.709"));
        assert!(converted.contains("Style: Default,&H40949494,Arial,&H80000000"));
        assert!(
            converted.contains(
                "{\\1c&H949494&\\t(0,100,\\c&H385388&)\\clip(0,0,9,9)\\3c&H949494&\\c\\alpha&H80&}a\\Nb{\\2c&H949494&"
            ),
            "{converted}"
        );
        assert!(!converted.contains("FFFFFF"));
        assert_eq!(converted.matches("[V4+ Styles]").count(), 1);
    }

    #[test]
    fn ssa_decimals_and_a_missing_format_line_are_read() {
        let converted = ass_script_to_pq(
            "[V4 Styles]\nStyle: *Default,Arial,20,16777215,-1,0x00FFFFFF,0,0,0\n",
        );
        assert!(converted.contains("&H00949494,&HFF949494,&H00949494,&H00000000,0,0"));
    }

    #[test]
    fn a_script_without_a_default_style_gets_a_converted_one() {
        let converted = ass_script_to_pq("[V4+ Styles]\nStyle: Sign,Arial,20,&H0,&H0,&H0,&H0\n");
        assert!(converted.contains("Style: Default,Arial,18,&H00949494"));
    }

    /// Each value was drawn through libass and read back; these are the
    /// colours it drew.
    #[test]
    fn odd_colours_are_read_the_way_libass_reads_them() {
        let (white, red, black) = ("949494", "385388", "000000");
        for (tag, drawn) in [
            ("\\c&HFF0000FF&", white),
            ("\\c&H7F0000FF&", red),
            ("\\c&HFFFFFFFFFF&", white),
            ("\\c&H-1&", white),
            ("\\c&H+0000FF&", red),
            ("\\c&H0x0000FF&", red),
            ("\\c0xFFFFFF", white),
            ("\\c(&H0000FF&)", red),
            ("\\1c( &HFFFFFF& )", white),
            ("\\c(&H0000FF&,1)", red),
            ("\\c&h0000FF&", black),
            ("\\cwhite", black),
        ] {
            let converted = ass_script_to_pq(&format!("Dialogue: 0,0,0,A,,0,0,0,,{{{tag}}}x"));
            assert!(
                converted.contains(&format!("c&H{drawn}&}}x")),
                "{tag}: {converted}"
            );
        }
        for (field, drawn) in [
            ("&H10000000FF", "00385388"),
            ("0x0000FFzz", "00385388"),
            ("&H 0000FF", "00385388"),
            ("+255", "00385388"),
            ("&H-1", "FF949494"),
            ("-16777216", "FF000000"),
            ("white", "00000000"),
            ("&H", "00000000"),
        ] {
            assert_eq!(convert_style_colour(field), format!("&H{drawn}"), "{field}");
        }
    }

    #[test]
    fn a_style_is_converted_under_any_header() {
        for header in ["[Junk]", "[V4+ Styles] x", "[V4+ Styles]\n[Junk]"] {
            let converted = ass_script_to_pq(&format!(
                "{header}\nStyle: Default,Arial,20,&HFFFFFF,&HFFFFFF,&HFFFFFF,&HFFFFFF,0\n"
            ));
            assert!(!converted.contains("FFFFFF"), "{converted}");
        }
        let nested = ass_script_to_pq("Dialogue: 0,0,0,A,,0,0,0,,{\\t(0,9,\\c(&HFFFFFF&))\\b1}x");
        assert!(nested.contains("{\\t(0,9,\\c&H949494&)\\b1}x"), "{nested}");
    }

    #[test]
    fn odd_text_never_panics() {
        for body in [
            "",
            "[",
            "{\\",
            "{\\c",
            "{\\1",
            "[Events]\nDialogue: {\\ c é&H",
            "[Events]\nDialogue: {}{\\t(\\c}",
            "[V4+ Styles]\nStyle:",
            "[V4+ Styles]\nFormat:\nStyle: é",
        ] {
            assert!(ass_script_to_pq(body).contains("YCbCr Matrix: None"));
        }
    }
}
