//! What a finished SVG may hold. The renderer writes no scripts or links of its own, and the
//! source is cut down before; this is the last gate, so a mistake in either can't put one into a
//! picture that is shown, saved or put in a document. Only what is known to be harmless passes.

use resvg::usvg::roxmltree::{Document, ParsingOptions};

use crate::Refusal;

/// The most elements a picture may have.
const ELEMENTS_MAX: u32 = 20_000;

const ELEMENTS: [&str; 27] = [
    "circle",
    "clipPath",
    "defs",
    "desc",
    "ellipse",
    "feDropShadow",
    "feFlood",
    "feGaussianBlur",
    "feMerge",
    "feMergeNode",
    "feOffset",
    "filter",
    "g",
    "line",
    "linearGradient",
    "marker",
    "path",
    "pattern",
    "polygon",
    "polyline",
    "rect",
    "stop",
    "style",
    "svg",
    "symbol",
    "text",
    "title",
];
const MORE: [&str; 3] = ["mask", "tspan", "use"];

pub(crate) fn safe(svg: &str) -> Result<(), Refusal> {
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: ELEMENTS_MAX * 2,
        ..Default::default()
    };
    let doc = Document::parse_with_options(svg, options).map_err(|e| match e {
        resvg::usvg::roxmltree::Error::NodesLimitReached => Refusal::TooBig,
        _ => Refusal::Wrong,
    })?;
    for node in doc.descendants() {
        if node.is_pi() {
            return Err(Refusal::Wrong);
        }
        if !node.is_element() {
            continue;
        }
        let name = node.tag_name().name();
        if !ELEMENTS.contains(&name) && !MORE.contains(&name) {
            return Err(Refusal::Wrong);
        }
        let css = (name == "style").then(|| node.text().unwrap_or_default());
        if css.is_some_and(|css| !harmless(css)) {
            return Err(Refusal::Wrong);
        }
        for a in node.attributes() {
            let (name, value) = (a.name().to_ascii_lowercase(), a.value().trim());
            let ok = match name.as_str() {
                "href" | "src" => value.starts_with('#'),
                n if n.starts_with("on") => false,
                // Words, never read as CSS.
                "id" | "class" => true,
                n if n.starts_with("data-") || n.starts_with("aria-") => true,
                _ => harmless(value),
            };
            if !ok {
                return Err(Refusal::Wrong);
            }
        }
    }
    Ok(())
}

/// Nothing in it that fetches: `url()` only for a part of the picture itself, and no CSS escape,
/// which could spell one.
fn harmless(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    let own = |(at, m): (usize, &str)| {
        value[at + m.len()..]
            .trim_start_matches(['"', '\'', ' '])
            .starts_with('#')
    };
    !["@import", "image-set", "\\"]
        .iter()
        .any(|bad| value.contains(bad))
        && value.match_indices("url(").all(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(inner: &str) -> Result<(), Refusal> {
        safe(&format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">{inner}</svg>"#
        ))
    }

    #[test]
    fn a_plain_picture_passes() {
        svg(r##"<defs><marker id="a"/></defs><g marker-end="url(#a)"><path d="M0 0"/><text>url(x) <tspan>on</tspan></text><use href="#a"/></g><style>.a{fill:url("#a")}</style>"##).unwrap();
    }

    #[test]
    fn nothing_that_runs_opens_or_loads_passes() {
        for bad in [
            "<script>1</script>",
            r#"<a href="https://evil.example"><text>x</text></a>"#,
            r#"<image href="https://evil.example/p.png"/>"#,
            r#"<image href="data:image/png;base64,AA"/>"#,
            "<foreignObject><p/></foreignObject>",
            r#"<use href="other.svg#a"/>"#,
            r#"<use xlink:href="file:///etc/passwd"/>"#,
            r#"<rect onclick="x()"/>"#,
            r#"<rect onLoad="x()"/>"#,
            r#"<rect fill="url(https://evil.example/a)"/>"#,
            r#"<rect style="fill:URL( 'https://evil.example')"/>"#,
            "<style>@import 'https://evil.example';</style>",
            r"<style>@\69mport 'x';</style>",
            r#"<rect fill="u\72l(https://evil.example)"/>"#,
            "<animate/>",
            "<?xml-stylesheet href='x'?>",
        ] {
            assert_eq!(svg(bad), Err(Refusal::Wrong), "{bad}");
        }
        assert_eq!(
            safe("<!DOCTYPE svg [<!ENTITY a 'b'>]><svg/>"),
            Err(Refusal::Wrong)
        );
        assert_eq!(safe("<svg"), Err(Refusal::Wrong));
        assert_eq!(
            svg(&"<g/>".repeat(ELEMENTS_MAX as usize * 2 + 1)),
            Err(Refusal::TooBig)
        );
    }
}
