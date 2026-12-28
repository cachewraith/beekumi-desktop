//! Mermaid as SVG, by `merman`, in the theme's own look.

use std::sync::Arc;
use std::time::Duration;

use merman::svg::{RenderCapability, RenderCapabilityPolicy, RenderResourcePolicy, SvgPipeline};
use merman::theme::{Appearance, ThemeCompiler, ThemeSelection};
use merman::{
    OperationControl, RenderError, RenderOutput, RenderRequest, Renderer, SvgEnvironment,
    SvgRequest,
};
use serde_json::json;

use crate::fonts::{self, Fonts};
use crate::{Look, Refusal, Rgb};

/// The renderer looks at this itself, between its steps. [`crate::child`] ends what doesn't.
const LIMIT: Duration = Duration::from_secs(2);

/// `code` (already cleaned) as SVG on no background.
pub(crate) fn svg(code: &str, look: &Look, fonts: &Arc<Fonts>) -> Result<String, Refusal> {
    let theme = ThemeCompiler::new()
        .compile_json(theme(look).to_string().as_bytes(), Some(appearance(look)))
        .map_err(|_| Refusal::Wrong)?;
    let fonts = fonts.clone();
    let base = SvgEnvironment::deterministic()
        .with_resource_policy(RenderResourcePolicy::interactive())
        .with_line_width_measurer(move |text, style| {
            let mono = style.font_family.as_deref().is_some_and(fonts::names_mono);
            let weight = fonts::weight(style.font_weight.as_deref());
            fonts.width(text, mono, weight, style.font_size)
        });
    let control = OperationControl::new().with_deadline(LIMIT);
    let render = |environment: SvgEnvironment, pipeline: Option<SvgPipeline>| {
        let mut request = SvgRequest {
            environment,
            pipeline,
            ..Default::default()
        }
        .with_native_theme(ThemeSelection::compiled(theme.clone()));
        request.options.diagram_id = Some("d".into());
        Renderer::new().render(RenderRequest::svg(code, control.clone(), request))
    };
    // Its own drawing first, plain shapes and text. What that can't do yet (a stick figure, a
    // lost message) is drawn as Mermaid itself does, with its HTML labels turned into text.
    let plain = RenderCapabilityPolicy::unrestricted().with_denied(RenderCapability::ParitySvg);
    let drawn = match render(base.clone().with_capability_policy(plain), None) {
        Err(RenderError::Svg(merman::svg::RenderError::MissingCapability { .. })) => {
            render(base, Some(SvgPipeline::resvg_safe()))
        }
        drawn => drawn,
    };
    match drawn {
        Ok(RenderOutput::Svg(Some(svg))) => Ok(svg.into_parts().0),
        Ok(_) => Err(Refusal::Wrong),
        Err(RenderError::ResourceLimitExceeded(_)) => Err(Refusal::TooBig),
        Err(RenderError::Cancelled(_)) => Err(Refusal::Stopped),
        Err(_) => Err(Refusal::Wrong),
    }
}

fn appearance(look: &Look) -> Appearance {
    if look.dark {
        Appearance::Dark
    } else {
        Appearance::Light
    }
}

/// The look as merman's theme document: thin lines, flat fills, no colour but on branches.
fn theme(look: &Look) -> serde_json::Value {
    let c = |rgb: Rgb| rgb.to_string();
    // Branches, periods and tasks: told apart by where they are, not by colours.
    let (inks, fills) = (vec![c(look.line); 4], vec![c(look.surface); 4]);
    let layer = json!({
        "seed": {
            "canvas": c(look.canvas),
            "surface": c(look.surface),
            "ink": c(look.ink),
            "accent": c(look.accent),
            "callout": c(look.strong),
        },
        "roles": {
            "canvas": "transparent",
            "surface.node": c(look.surface),
            "surface.container": c(look.group),
            "surface.emphasis": c(look.strong),
            "surface.callout": c(look.strong),
            "stroke.border": c(look.border),
            "stroke.connector": c(look.line),
            "stroke.guide": c(look.border),
            "text.primary": c(look.ink),
            "text.muted": c(look.muted),
            "text.title": c(look.muted),
            "text.callout": c(look.ink),
            "text.on_emphasis": c(look.ink),
        },
        "data": { "ink": inks, "fill": fills, "fill_ink": c(look.ink) },
    });
    let mode = if look.dark { "dark" } else { "light" };
    json!({
        "schema_version": 2,
        "default_appearance": mode,
        "typography": {
            "sans": [fonts::UI, "sans-serif"],
            "mono": [fonts::MONO, "monospace"],
            "body_family": "sans",
            "title_family": "sans",
            "code_family": "mono",
            "base_size_px": look.text_px(),
            "title_weight": 600,
            "label_weight": 400,
        },
        "form": {
            "density": "balanced",
            "radius": look.radius,
            "container_radius": look.radius + 2,
            "stroke_width": 1,
            "connector_width": 1.25,
            "edge_style": "curved",
            "marker_style": "filled",
            "edge_label_bg": "canvas",
            "elevation": "flat",
        },
        "appearances": { mode: layer },
    })
}
