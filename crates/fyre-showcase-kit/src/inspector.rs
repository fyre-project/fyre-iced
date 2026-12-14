//! 3-Tab Syntax-Highlighted Source Inspector (`VML` · `iced.vss` · `tokens.vss`) + Copy button
//! (`SPEC.md` §12.2).

use iced::widget::{button, column, container, rich_text, row, rule, scrollable, span, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding};

/// Active tab inside the 3-tab Source Inspector drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Vml,
    IcedVss,
    TokensVss,
}

impl InspectorTab {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vml => "VML",
            Self::IcedVss => "iced.vss",
            Self::TokensVss => "tokens.vss",
        }
    }
}

/// Renders the 3-tab syntax-highlighted Source Inspector pane with a Copy button
/// and both vertical and horizontal scrolling.
#[allow(clippy::too_many_arguments)]
pub fn view_source_inspector<'a, Message: Clone + 'a>(
    active_tab: InspectorTab,
    vml_source: &'a str,
    iced_vss: &'a str,
    tokens_vss: &'a str,
    copied_feedback: bool,
    pane_width: f32,
    on_select_tab: impl Fn(InspectorTab) -> Message + 'a,
    on_copy: Message,
) -> Element<'a, Message> {
    let tab_bar = row![
        tab_button(InspectorTab::Vml, active_tab, &on_select_tab),
        tab_button(InspectorTab::IcedVss, active_tab, &on_select_tab),
        tab_button(InspectorTab::TokensVss, active_tab, &on_select_tab),
        button(text(if copied_feedback { "Copied!" } else { "Copy" }).size(12))
            .padding(Padding::from([5, 10]))
            .style(if copied_feedback { button::success } else { button::primary })
            .on_press(on_copy),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .wrap()
    .vertical_spacing(6);

    let active_src = match active_tab {
        InspectorTab::Vml => vml_source,
        InspectorTab::IcedVss => iced_vss,
        InspectorTab::TokensVss => tokens_vss,
    };

    let highlighted_lines: Vec<Element<'a, Message>> = active_src
        .lines()
        .enumerate()
        .map(|(line_no, line)| {
            let num = text(format!("{:>3} ", line_no + 1))
                .size(12)
                .font(Font::MONOSPACE)
                .color(Color::from_rgb8(100, 116, 139));
            let spans = match active_tab {
                InspectorTab::Vml => highlight_vml_line(line),
                InspectorTab::IcedVss | InspectorTab::TokensVss => highlight_vss_line(line),
            };
            let code_el: Element<'a, Message> =
                rich_text::<(), Message, iced::Theme, iced::Renderer>(spans)
                    .size(12)
                    .font(Font::MONOSPACE)
                    .wrapping(text::Wrapping::None)
                    .into();
            row![num, code_el].spacing(4).into()
        })
        .collect();

    let body = scrollable(column(highlighted_lines).spacing(2).padding(8))
        .direction(scrollable::Direction::Both {
            vertical: scrollable::Scrollbar::default(),
            horizontal: scrollable::Scrollbar::default(),
        })
        .width(Length::Fill)
        .height(Length::Fill);

    container(
        column![
            text("Source Inspector").size(14).color(Color::from_rgb8(248, 250, 252)),
            tab_bar,
            rule::horizontal(1),
            body,
        ]
        .spacing(8)
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fixed(pane_width.clamp(280.0, 430.0)))
    .height(Length::Fill)
    .padding(12)
    .style(|_| container::Style {
        background: Some(Background::Color(Color::from_rgb8(11, 17, 30))),
        border: Border { color: Color::from_rgb8(51, 65, 85), width: 1.0, radius: 0.0.into() },
        ..Default::default()
    })
    .into()
}

fn tab_button<'a, Message: Clone + 'a>(
    tab: InspectorTab,
    active: InspectorTab,
    on_select: &impl Fn(InspectorTab) -> Message,
) -> Element<'a, Message> {
    button(text(tab.label()).size(12))
        .padding(Padding::from([5, 10]))
        .style(if tab == active { button::primary } else { button::secondary })
        .on_press(on_select(tab))
        .into()
}

/// Highlights a single VML source line into colored Iced text spans (100% UTF-8 safe).
#[must_use]
pub fn highlight_vml_line<'a>(line: &'a str) -> Vec<iced::widget::text::Span<'a, (), Font>> {
    let tag_color = Color::from_rgb8(56, 189, 248);
    let attr_color = Color::from_rgb8(251, 191, 36);
    let str_color = Color::from_rgb8(74, 222, 128);
    let punct_color = Color::from_rgb8(148, 163, 184);
    let text_color = Color::from_rgb8(226, 232, 240);

    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let start = i;
            i += 1;
            if i < bytes.len() && (bytes[i] == b'/' || bytes[i] == b'!') {
                i += 1;
            }
            out.push(span(&line[start..i]).color(punct_color));
            let name_start = i;
            while i < bytes.len() && !matches!(bytes[i], b' ' | b'\t' | b'>' | b'/') {
                i += 1;
            }
            if i > name_start {
                out.push(span(&line[name_start..i]).color(tag_color));
            }
            while i < bytes.len() && bytes[i] != b'>' {
                if bytes[i] == b'"' {
                    let s_start = i;
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'"' {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                    out.push(span(&line[s_start..i]).color(str_color));
                } else if bytes[i].is_ascii_alphabetic() {
                    let a_start = i;
                    while i < bytes.len() && !matches!(bytes[i], b'=' | b' ' | b'>' | b'/') {
                        i += 1;
                    }
                    out.push(span(&line[a_start..i]).color(attr_color));
                } else {
                    let p_start = i;
                    let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                    out.push(span(&line[p_start..i]).color(punct_color));
                }
            }
            if i < bytes.len() && bytes[i] == b'>' {
                out.push(span(&line[i..=i]).color(punct_color));
                i += 1;
            }
        } else {
            let t_start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            out.push(span(&line[t_start..i]).color(text_color));
        }
    }
    if out.is_empty() {
        out.push(span(" ").color(text_color));
    }
    out
}

fn highlight_vss_line<'a>(line: &'a str) -> Vec<iced::widget::text::Span<'a, (), Font>> {
    let at_color = Color::from_rgb8(192, 132, 252);
    let sel_color = Color::from_rgb8(56, 189, 248);
    let prop_color = Color::from_rgb8(251, 191, 36);
    let comment_color = Color::from_rgb8(100, 116, 139);
    let text_color = Color::from_rgb8(226, 232, 240);

    let trimmed = line.trim_start();
    let color = if trimmed.starts_with("/*") || trimmed.starts_with('*') {
        comment_color
    } else if trimmed.starts_with('@') {
        at_color
    } else if trimmed.starts_with("--") {
        prop_color
    } else if trimmed.ends_with('{') || trimmed.starts_with('.') || trimmed.starts_with('&') {
        sel_color
    } else {
        text_color
    };
    vec![span(if line.is_empty() { " " } else { line }).color(color)]
}

#[cfg(test)]
mod tests {
    use super::highlight_vml_line;

    #[test]
    fn highlight_vml_line_handles_multibyte_utf8_inside_and_outside_tags() {
        let samples = [
            r#"<Badge tone="success">🔥 iced · crane-mock — 日本語</Badge>"#,
            r#"<Card ·="🚀" 🔥="✨" 🌈>Café — résumé — 中文</Card>"#,
            r#"<Text title=🔥 data-note=©>Multi-byte emojis: 🚀🎉🦊</Text>"#,
            r#"<Button ·>Click 🦀</Button>"#,
        ];
        for sample in samples {
            let spans = highlight_vml_line(sample);
            let reconstructed: String = spans.iter().map(|s| s.text.as_ref()).collect();
            assert_eq!(reconstructed, sample);
        }
    }
}
