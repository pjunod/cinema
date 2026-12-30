//! QR codes the server draws itself, with the Cinema icon on their center.
//!
//! The pages and apps that draw their own follow the same rule: medium correction or better, and an icon a fifth of
//! the code wide, which leaves the correction room to spare for glare and blur.

use qrcode::{render::svg, EcLevel, QrCode, Version};

/// `docs/brand/icon-master.svg` without its background, which the caller draws rounded.
const MARK: &str = r##"<path d="M689 335 A250 250 0 1 0 689 689" fill="none" stroke="#ededef" stroke-width="110" stroke-linecap="round"/><path d="M445 650 H545" fill="none" stroke="#e5484d" stroke-width="48" stroke-linecap="round"/>"##;

/// The width of the square the icon covers, in modules: a fifth of the code, and odd to sit on its center.
fn icon_modules(size: usize) -> usize {
    size / 10 * 2 + 1
}

/// `text` as an SVG image at least `min_side` wide, or `None` when it does not fit one code.
pub fn svg(text: &str, min_side: usize) -> Option<String> {
    // Numeric runs such as a port can fit version 1 even in a longer address.
    // Leave room for scan errors after the icon covers the center modules.
    let mut code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok()?;
    if code.version() == Version::Normal(1) {
        code = QrCode::with_version(text.as_bytes(), Version::Normal(2), EcLevel::Q).ok()?;
    }
    let size = code.width();
    let module = min_side.div_ceil(size + 8).max(1);
    let image = code
        .render::<svg::Color>()
        .module_dimensions(module as u32, module as u32)
        .dark_color(svg::Color("#111217"))
        .light_color(svg::Color("#ffffff"))
        .build();
    let width = icon_modules(size) * module;
    let left = (size + 8) * module / 2 - width / 2;
    // The code turns smoothing off for its own squares; the icon needs it.
    let icon = format!(
        r##"<rect x="{left}" y="{left}" width="{width}" height="{width}" fill="#ffffff"/><svg x="{left}" y="{left}" width="{width}" height="{width}" viewBox="-70 -70 1164 1164" shape-rendering="auto"><rect width="1024" height="1024" rx="205" fill="#0a0a0c"/>{MARK}</svg></svg>"##
    );
    Some(format!("{}{icon}", image.strip_suffix("</svg>")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The image's side, and the icon's left edge and width, in pixels.
    fn measured(image: &str) -> (usize, usize, usize) {
        let numbers = |pattern: &str| -> Vec<usize> {
            let found = regex::Regex::new(pattern).expect("pattern").captures(image);
            let found = found.expect("present in the image");
            let numbers = found.iter().skip(1).flatten();
            numbers
                .map(|n| n.as_str().parse().expect("number"))
                .collect()
        };
        let side = numbers(r#"<svg [^>]*?\bwidth="(\d+)""#)[0];
        let icon = numbers(r#"<svg x="(\d+)" y="\d+" width="(\d+)""#);
        (side, icon[0], icon[1])
    }

    #[test]
    fn the_icon_covers_a_fifth_of_the_code_in_whole_modules_at_its_center() {
        // (text, modules wide): the first would fit the smallest code at medium correction, which has too little.
        for (text, size) in [
            ("http://nas".to_owned(), 25),
            ("http://pi:32400".to_owned(), 25),
            ("http://nas:80".to_owned(), 25),
            ("http://10.42.4.14:32400".to_owned(), 25),
            ("x".repeat(300), 69),
        ] {
            let image = svg(&text, 240).expect("fits a code");
            let (side, left, icon) = measured(&image);
            let module = side / (size + 8);
            assert!(side >= 240 && side % (size + 8) == 0, "{side}");
            assert_eq!(icon, icon_modules(size) * module);
            assert_eq!(left * 2 + icon, side, "centered");
            assert_eq!(left % module, 0);
            assert!(image.contains("#e5484d") && image.ends_with("</svg></svg>"));
        }
        assert!(svg(&"x".repeat(5000), 240).is_none());
    }
}
