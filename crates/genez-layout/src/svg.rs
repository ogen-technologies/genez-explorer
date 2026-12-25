use crate::{LayoutOutput, PaintCommand, Rect};
use genez_css::Color;
use std::fmt::Write;

/// A standalone vector artifact of the actual computed display list. Remote
/// images are represented by inert placeholders; no external URI is embedded.
pub fn to_svg(layout: &LayoutOutput) -> String {
    let mut output=format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">",layout.width,layout.height,layout.width,layout.height);
    let mut clips = 0;
    for command in &layout.commands {
        match command {
            PaintCommand::Fill {
                rect,
                color,
                radius,
                ..
            } => rectangle(&mut output, *rect, *color, *radius),
            PaintCommand::Border {
                rect,
                color,
                widths,
                radius,
                ..
            } => {
                if widths.iter().all(|v| (*v - widths[0]).abs() < 0.001) {
                    let half = widths[0] * 0.5;
                    let _=write!(output,"<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"none\" stroke=\"{}\" stroke-opacity=\"{}\" stroke-width=\"{}\"/>",rect.x+half,rect.y+half,(rect.width-widths[0]).max(0.0),(rect.height-widths[0]).max(0.0),radius,hex(*color),f32::from(color.a)/255.0,widths[0]);
                } else {
                    for edge in [
                        Rect {
                            x: rect.x,
                            y: rect.y,
                            width: rect.width,
                            height: widths[0],
                        },
                        Rect {
                            x: rect.x + rect.width - widths[1],
                            y: rect.y,
                            width: widths[1],
                            height: rect.height,
                        },
                        Rect {
                            x: rect.x,
                            y: rect.y + rect.height - widths[2],
                            width: rect.width,
                            height: widths[2],
                        },
                        Rect {
                            x: rect.x,
                            y: rect.y,
                            width: widths[3],
                            height: rect.height,
                        },
                    ] {
                        rectangle(&mut output, edge, *color, 0.0);
                    }
                }
            }
            PaintCommand::Text {
                rect,
                text,
                color,
                font_size,
                font_weight,
                font_family,
                italic,
                underline,
                ..
            } => {
                let _=write!(output,"<text x=\"{}\" y=\"{}\" fill=\"{}\" fill-opacity=\"{}\" font-size=\"{}\" font-weight=\"{}\" font-family=\"{}\" font-style=\"{}\" text-decoration=\"{}\">{}</text>",rect.x,rect.y+font_size,hex(*color),f32::from(color.a)/255.0,font_size,font_weight,escape(font_family),if *italic{"italic"}else{"normal"},if *underline{"underline"}else{"none"},escape(text));
            }
            PaintCommand::Image { rect, alt, .. } => {
                rectangle(
                    &mut output,
                    *rect,
                    Color {
                        r: 230,
                        g: 233,
                        b: 236,
                        a: 255,
                    },
                    0.0,
                );
                let _ = write!(
                    output,
                    "<text x=\"{}\" y=\"{}\" font-size=\"12\" fill=\"#334455\">{}</text>",
                    rect.x + 8.0,
                    rect.y + 20.0,
                    escape(alt)
                );
            }
            PaintCommand::PushClip(rect) => {
                let _=write!(output,"<defs><clipPath id=\"c{clips}\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></clipPath></defs><g clip-path=\"url(#c{clips})\">",rect.x,rect.y,rect.width,rect.height);
                clips += 1;
            }
            PaintCommand::PopClip => output.push_str("</g>"),
        }
    }
    output.push_str("</svg>");
    output
}
fn rectangle(output: &mut String, rect: Rect, color: Color, radius: f32) {
    let _=write!(output,"<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"{}\" fill-opacity=\"{}\"/>",rect.x,rect.y,rect.width,rect.height,radius,hex(color),f32::from(color.a)/255.0);
}
fn hex(color: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}
fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
