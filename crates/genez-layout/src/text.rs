use crate::{Rect, TextMeasurer, MAX_PAINT_COMMANDS};
use genez_css::{ComputedStyle, TextAlign, WhiteSpace};
use genez_dom::NodeId;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn collapsible_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{000c}')
}

#[derive(Clone, Debug)]
pub(crate) struct Span {
    pub node: NodeId,
    pub text: String,
    pub style: ComputedStyle,
}
#[derive(Clone, Debug)]
pub(crate) struct Fragment {
    pub node: NodeId,
    pub text: String,
    pub rect: Rect,
    pub style: ComputedStyle,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Flow {
    pub width: f32,
    pub height: f32,
    pub fragments: Vec<Fragment>,
}

/// Whitespace collapse spans node boundaries. Hard breaks are represented by
/// a preformatted newline span; long tokens wrap only at grapheme boundaries.
pub(crate) fn flow(
    spans: &[Span],
    width: f32,
    measurer: &dyn TextMeasurer,
    align: TextAlign,
) -> Flow {
    let width = width.max(1.0);
    let mut result = Flow::default();
    let mut x = 0.0_f32;
    let mut y = 0.0;
    let mut line_height = 0.0_f32;
    let mut line_start = 0;
    let mut pending_space = false;
    let finish_line = |result: &mut Flow, x: f32, y: f32, height: f32, start: usize| {
        let offset = match align {
            TextAlign::Left => 0.0,
            TextAlign::Center => (width - x).max(0.0) * 0.5,
            TextAlign::Right => (width - x).max(0.0),
        };
        for fragment in &mut result.fragments[start..] {
            fragment.rect.x += offset;
            fragment.rect.y = y + (height - fragment.rect.height).max(0.0) * 0.5;
        }
        result.width = result.width.max(x);
    };
    for span in spans {
        let pre = matches!(
            span.style.white_space,
            WhiteSpace::Pre | WhiteSpace::PreWrap
        );
        let wraps = !matches!(span.style.white_space, WhiteSpace::Pre | WhiteSpace::NoWrap);
        let mut tokens: Vec<String> = Vec::new();
        let mut word = String::new();
        for ch in span.text.chars() {
            if collapsible_space(ch) {
                if !word.is_empty() {
                    tokens.push(std::mem::take(&mut word));
                }
                if pre {
                    tokens.push(if ch == '\r' {
                        String::new()
                    } else {
                        ch.to_string()
                    });
                } else if !tokens.last().is_some_and(|token| token == " ") {
                    tokens.push(" ".into());
                }
            } else {
                word.push(ch);
            }
        }
        if !word.is_empty() {
            tokens.push(word);
        }
        for token in tokens {
            if token.is_empty() {
                continue;
            }
            if pre && token == "\n" {
                let height = line_height.max(span.style.line_height);
                finish_line(&mut result, x, y, height, line_start);
                y += height;
                x = 0.0;
                line_height = 0.0;
                line_start = result.fragments.len();
                pending_space = false;
                continue;
            }
            if !pre && token == " " {
                pending_space = true;
                continue;
            }
            let space = if pending_space && x > 0.0 {
                measurer.width(" ", &span.style).max(0.0)
            } else {
                0.0
            };
            pending_space = false;
            let token_width = measurer.width(&token, &span.style).max(0.0);
            if wraps && x > 0.0 && x + space + token_width > width {
                finish_line(&mut result, x, y, line_height, line_start);
                y += line_height;
                x = 0.0;
                line_height = 0.0;
                line_start = result.fragments.len();
            } else {
                x += space;
            }
            if wraps && token_width > width {
                for grapheme in token.graphemes(true) {
                    let advance = measurer.width(grapheme, &span.style).max(0.0);
                    if x > 0.0 && x + advance > width {
                        finish_line(&mut result, x, y, line_height, line_start);
                        y += line_height;
                        x = 0.0;
                        line_height = 0.0;
                        line_start = result.fragments.len();
                    }
                    result.fragments.push(Fragment {
                        node: span.node,
                        text: grapheme.into(),
                        rect: Rect {
                            x,
                            y,
                            width: advance,
                            height: span.style.line_height,
                        },
                        style: span.style.clone(),
                    });
                    x += advance;
                    line_height = line_height.max(span.style.line_height);
                    if result.fragments.len() >= MAX_PAINT_COMMANDS {
                        return result;
                    }
                }
            } else {
                result.fragments.push(Fragment {
                    node: span.node,
                    text: token,
                    rect: Rect {
                        x,
                        y,
                        width: token_width,
                        height: span.style.line_height,
                    },
                    style: span.style.clone(),
                });
                x += token_width;
                line_height = line_height.max(span.style.line_height);
            }
            if result.fragments.len() >= MAX_PAINT_COMMANDS {
                return result;
            }
        }
    }
    if line_start < result.fragments.len() {
        finish_line(&mut result, x, y, line_height, line_start);
        y += line_height;
    }
    result.height = y;
    result
}

pub(crate) fn intrinsic_width(
    spans: &[Span],
    measurer: &dyn TextMeasurer,
    min_content: bool,
) -> f32 {
    let mut width = 0.0_f32;
    for span in spans {
        if min_content {
            for word in span.text.split(collapsible_space) {
                width = width.max(measurer.width(word, &span.style));
            }
        } else {
            width += measurer.width(&span.text, &span.style);
        }
    }
    width.max(0.0)
}
