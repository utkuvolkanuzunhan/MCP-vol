//! README badges for an audit score: a shields.io static badge URL (Markdown),
//! a shields.io endpoint JSON document, or a self-contained flat SVG.
//!
//! Everything here is pure string formatting with the standard library: no network
//! calls, no tracking, and the SVG renders without any third-party service.

use mcp_vol::Tier;

/// Default link target for the Markdown badge.
pub const DEFAULT_LINK: &str = "https://github.com/utkuvolkanuzunhan/MCP-vol";

/// Score and tier rendered by every badge format.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BadgeData {
    pub score: f32,
    pub tier: Tier,
}

impl BadgeData {
    /// Badge message, e.g. `4.82/5 (A)`.
    pub fn message(&self) -> String {
        format!("{:.2}/5 ({})", self.score, self.tier)
    }

    /// shields.io named color for the tier.
    pub fn color_name(&self) -> &'static str {
        match self.tier {
            Tier::A => "brightgreen",
            Tier::B => "green",
            Tier::C => "yellow",
            Tier::D => "orange",
            Tier::F => "red",
        }
    }

    /// Hex value of [`Self::color_name`], used by the SVG renderer.
    fn color_hex(&self) -> &'static str {
        match self.tier {
            Tier::A => "#4c1",
            Tier::B => "#97ca00",
            Tier::C => "#dfb317",
            Tier::D => "#fe7d37",
            Tier::F => "#e05d44",
        }
    }
}

/// Parses the tier letter written in an `AuditReport` JSON summary.
pub fn parse_tier(raw: &str) -> Option<Tier> {
    match raw {
        "A" => Some(Tier::A),
        "B" => Some(Tier::B),
        "C" => Some(Tier::C),
        "D" => Some(Tier::D),
        "F" => Some(Tier::F),
        _ => None,
    }
}

/// shields.io static badge URL (`https://img.shields.io/badge/<label>-<message>-<color>`).
pub fn shields_url(label: &str, data: &BadgeData) -> String {
    format!(
        "https://img.shields.io/badge/{}-{}-{}",
        shields_escape(label),
        shields_escape(&data.message()),
        data.color_name()
    )
}

/// Markdown image link ready to paste into a README.
pub fn markdown(label: &str, link: &str, data: &BadgeData) -> String {
    let alt = format!("{label}: {}", data.message()).replace(['[', ']'], "");
    format!("[![{alt}]({})]({link})", shields_url(label, data))
}

/// shields.io endpoint JSON (`https://img.shields.io/endpoint?url=...`).
pub fn endpoint_json(label: &str, data: &BadgeData) -> String {
    serde_json::json!({
        "schemaVersion": 1,
        "label": label,
        "message": data.message(),
        "color": data.color_name(),
    })
    .to_string()
}

/// Self-contained flat-style SVG badge (no external requests when rendered).
pub fn svg(label: &str, data: &BadgeData) -> String {
    let message = data.message();
    let label_w = segment_width(label);
    let message_w = segment_width(&message);
    let total_w = label_w + message_w;
    let label_x = label_w as f32 / 2.0;
    let message_x = label_w as f32 + message_w as f32 / 2.0;
    let label_xml = xml_escape(label);
    let message_xml = xml_escape(&message);
    let color = data.color_hex();
    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{tw}" height="20" role="img" aria-label="{l}: {m}">"##,
            r##"<title>{l}: {m}</title>"##,
            r##"<linearGradient id="s" x2="0" y2="100%"><stop offset="0" stop-color="#bbb" stop-opacity=".1"/><stop offset="1" stop-opacity=".1"/></linearGradient>"##,
            r##"<clipPath id="r"><rect width="{tw}" height="20" rx="3" fill="#fff"/></clipPath>"##,
            r##"<g clip-path="url(#r)"><rect width="{lw}" height="20" fill="#555"/><rect x="{lw}" width="{mw}" height="20" fill="{c}"/><rect width="{tw}" height="20" fill="url(#s)"/></g>"##,
            r##"<g fill="#fff" text-anchor="middle" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" font-size="11">"##,
            r##"<text x="{lx}" y="15" fill="#010101" fill-opacity=".3">{l}</text><text x="{lx}" y="14">{l}</text>"##,
            r##"<text x="{mx}" y="15" fill="#010101" fill-opacity=".3">{m}</text><text x="{mx}" y="14">{m}</text>"##,
            r##"</g></svg>"##
        ),
        tw = total_w,
        lw = label_w,
        mw = message_w,
        lx = label_x,
        mx = message_x,
        l = label_xml,
        m = message_xml,
        c = color,
    )
}

/// Width of one badge segment: estimated Verdana 11px text width plus 5px padding per side.
fn segment_width(text: &str) -> u32 {
    let width: f32 = text.chars().map(char_width).sum();
    width.ceil() as u32 + 10
}

/// Approximate Verdana 11px advance widths (close enough for a 20px-high badge).
fn char_width(c: char) -> f32 {
    match c {
        'i' | 'l' | 'j' | '\'' | '|' | '!' => 3.1,
        ' ' | '.' | ',' | ':' | ';' => 3.9,
        'f' | 'r' | 't' | 'I' => 4.3,
        '(' | ')' | '[' | ']' | '-' | '/' => 4.6,
        'm' => 10.7,
        'w' => 8.9,
        'M' | 'W' => 10.6,
        '0'..='9' => 7.0,
        'A'..='Z' => 7.5,
        _ => 6.6,
    }
}

/// Escapes a shields.io static badge path segment (`-` → `--`, `_` → `__`, then percent-encoding).
fn shields_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    for c in raw.chars() {
        match c {
            '-' => out.push_str("--"),
            '_' => out.push_str("__"),
            'A'..='Z' | 'a'..='z' | '0'..='9' | '.' | '~' => out.push(c),
            _ => {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
        }
    }
    out
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(score: f32) -> BadgeData {
        BadgeData {
            score,
            tier: Tier::from_score(score),
        }
    }

    #[test]
    fn message_and_color_follow_the_tier() {
        assert_eq!(data(5.0).message(), "5.00/5 (A)");
        assert_eq!(data(5.0).color_name(), "brightgreen");
        assert_eq!(data(3.6).color_name(), "green");
        assert_eq!(data(2.6).color_name(), "yellow");
        assert_eq!(data(1.9).color_name(), "orange");
        assert_eq!(data(1.2).message(), "1.20/5 (F)");
        assert_eq!(data(1.2).color_name(), "red");
    }

    #[test]
    fn shields_url_escapes_dashes_underscores_and_reserved_characters() {
        assert_eq!(
            shields_url("mcp-vol", &data(4.82)),
            "https://img.shields.io/badge/mcp--vol-4.82%2F5%20%28A%29-brightgreen"
        );
        assert_eq!(shields_escape("a_b c"), "a__b%20c");
        assert_eq!(shields_escape("ü"), "%C3%BC");
    }

    #[test]
    fn markdown_links_to_the_given_target() {
        assert_eq!(
            markdown("mcp-vol", DEFAULT_LINK, &data(4.0)),
            "[![mcp-vol: 4.00/5 (B)](https://img.shields.io/badge/mcp--vol-4.00%2F5%20%28B%29-green)](https://github.com/utkuvolkanuzunhan/MCP-vol)"
        );
        assert!(markdown("[x]", "https://example.com", &data(4.0)).starts_with("[![x: "));
    }

    #[test]
    fn endpoint_json_matches_the_shields_schema() {
        let v: serde_json::Value =
            serde_json::from_str(&endpoint_json("mcp-vol", &data(2.0))).unwrap();
        assert_eq!(v["schemaVersion"], 1);
        assert_eq!(v["label"], "mcp-vol");
        assert_eq!(v["message"], "2.00/5 (D)");
        assert_eq!(v["color"], "orange");
    }

    #[test]
    fn svg_is_self_contained_and_escaped() {
        let out = svg("a<b&c", &data(5.0));
        assert!(out.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(out.ends_with("</svg>"));
        assert!(out.contains("a&lt;b&amp;c: 5.00/5 (A)"));
        assert!(out.contains("fill=\"#4c1\""));
        assert!(!out.contains("<a<b"));
        assert!(!out.contains("href"));
    }

    #[test]
    fn svg_width_grows_with_text() {
        assert!(segment_width("mcp-vol") < segment_width("mcp-vol quality score"));
        assert_eq!(segment_width(""), 10);
    }

    #[test]
    fn parse_tier_accepts_report_letters_only() {
        assert_eq!(parse_tier("A"), Some(Tier::A));
        assert_eq!(parse_tier("F"), Some(Tier::F));
        assert_eq!(parse_tier("E"), None);
    }
}
