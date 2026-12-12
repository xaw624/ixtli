//! Piezas visuales de Ixtli usadas por las ventanas de Linux y Windows.

use iced::widget::{
    button, column, container, horizontal_space, image, row, scrollable, text, Space,
};
use iced::{
    border, color, font, Alignment, Background, Color, ContentFit, Element, Font, Length, Theme,
};

// Paleta: fondo oscuro con acento verde jade.
pub(crate) const BACKGROUND: Color = color!(0x12141a);
pub(crate) const CARD: Color = color!(0x1c1f27);
pub(crate) const INSET: Color = color!(0x12141a);
pub(crate) const LINE: Color = color!(0x2a2e39);
pub(crate) const TEXT: Color = color!(0xe8eaed);
pub(crate) const MUTED: Color = color!(0x9aa1ad);
pub(crate) const JADE: Color = color!(0x2ec4a6);
pub(crate) const AMBER: Color = color!(0xf5a524);
pub(crate) const RED: Color = color!(0xe5484d);
pub(crate) const GRAY: Color = color!(0x5b6270);
pub(crate) const ON_ACCENT: Color = color!(0x06231d);

pub(crate) const BOLD: Font = Font {
    weight: font::Weight::Bold,
    ..Font::DEFAULT
};

pub(crate) fn theme() -> Theme {
    Theme::custom(
        "Ixtli".to_string(),
        iced::theme::Palette {
            background: BACKGROUND,
            text: TEXT,
            primary: JADE,
            success: JADE,
            danger: RED,
        },
    )
}

pub(crate) fn header<'a, Message: 'a>(subtitle: &'a str) -> Element<'a, Message> {
    column![
        text("Ixtli").size(30).font(BOLD),
        text(subtitle).size(14).color(MUTED),
    ]
    .spacing(2)
    .into()
}

pub(crate) fn layout<'a, Message: 'a>(
    content: iced::widget::Column<'a, Message>,
) -> Element<'a, Message> {
    let content = content.spacing(14).padding(20).max_width(560);
    container(scrollable(content))
        .center_x(Length::Fill)
        .height(Length::Fill)
        .into()
}

pub(crate) fn status_card<'a, Message: Clone + 'a>(
    color: Color,
    title: &'a str,
    detail: String,
    warning: Option<String>,
) -> Element<'a, Message> {
    let mut words = column![
        text(title).size(20).font(BOLD),
        text(detail).size(13).color(MUTED),
    ]
    .spacing(4)
    .width(Length::Fill);
    if let Some(warning) = warning {
        words = words.push(text(warning).size(13).color(AMBER));
    }
    card(
        row![dot(color, 14.0), words]
            .spacing(14)
            .align_y(Alignment::Center),
    )
}

pub(crate) fn preview_card<'a, Message: Clone + 'a>(
    handle: Option<&image::Handle>,
    note: &'a str,
    action: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let picture: Element<'a, Message> = match handle {
        Some(handle) => image(handle.clone())
            .width(Length::Fill)
            .height(Length::Fixed(230.0))
            .content_fit(ContentFit::Contain)
            .into(),
        None => container(text(note).size(13).color(MUTED))
            .center_x(Length::Fill)
            .padding([24, 0])
            .into(),
    };
    let footer = row![
        text("Vista previa").size(13).color(MUTED),
        horizontal_space()
    ]
    .push_maybe(action)
    .align_y(Alignment::Center);
    card(column![picture, footer].spacing(12))
}

pub(crate) enum Power {
    Off,
    Starting,
    Live,
    #[cfg(windows)]
    Stopping,
}

pub(crate) fn power_button<'a, Message: Clone + 'a>(
    phase: Power,
    action: Option<Message>,
) -> Element<'a, Message> {
    let (label, color, text_color) = match phase {
        Power::Off => ("Encender", JADE, ON_ACCENT),
        Power::Starting => ("Cancelar", LINE, TEXT),
        Power::Live => ("Apagar", RED, Color::WHITE),
        #[cfg(windows)]
        Power::Stopping => ("Apagando…", LINE, TEXT),
    };
    button(text(label).size(17).font(BOLD).width(Length::Fill).center())
        .width(Length::Fill)
        .padding(15)
        .on_press_maybe(action)
        .style(move |_, status| {
            let (background, text_color) = match status {
                button::Status::Active => (color, text_color),
                button::Status::Hovered => (mix(color, Color::WHITE, 0.12), text_color),
                button::Status::Pressed => (mix(color, Color::BLACK, 0.15), text_color),
                button::Status::Disabled => (LINE, GRAY),
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color,
                border: border::rounded(12),
                ..button::Style::default()
            }
        })
        .into()
}

pub(crate) fn mix(a: Color, b: Color, amount: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * amount,
        g: a.g + (b.g - a.g) * amount,
        b: a.b + (b.b - a.b) * amount,
        a: 1.0,
    }
}

pub(crate) fn card<'a, Message: Clone + 'a>(
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(content)
        .padding(18)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(CARD)),
            border: border::rounded(14).color(LINE).width(1),
            ..container::Style::default()
        })
        .into()
}

pub(crate) fn dot<'a, Message: Clone + 'a>(color: Color, size: f32) -> Element<'a, Message> {
    container(Space::new(size, size))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: border::rounded(size / 2.0),
            ..container::Style::default()
        })
        .into()
}

/// Botón de un formulario; sin mensaje queda apagado.
pub(crate) fn form_button<'a, Message: Clone + 'a>(
    label: &'a str,
    message: Option<Message>,
) -> Element<'a, Message> {
    button(text(label).size(13))
        .padding([8, 12])
        .on_press_maybe(message)
        .style(|_, status| {
            let (background, text_color) = match status {
                button::Status::Disabled => (LINE, GRAY),
                button::Status::Hovered => (mix(JADE, Color::WHITE, 0.12), ON_ACCENT),
                _ => (JADE, ON_ACCENT),
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color,
                border: border::rounded(8),
                ..button::Style::default()
            }
        })
        .into()
}

pub(crate) fn small_button<'a, Message: Clone + 'a>(
    label: &'a str,
    message: Message,
) -> Element<'a, Message> {
    button(text(label).size(13))
        .padding([7, 12])
        .on_press(message)
        .style(|_, status| {
            let background = match status {
                button::Status::Hovered => mix(LINE, Color::WHITE, 0.1),
                button::Status::Pressed => mix(LINE, Color::BLACK, 0.2),
                _ => LINE,
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color: TEXT,
                border: border::rounded(8),
                ..button::Style::default()
            }
        })
        .into()
}

/// Botón de un grupo de opciones; `selected` lo pinta de jade.
/// Sin `enabled`, no responde y se ve apagado.
#[cfg(target_os = "linux")]
pub(crate) fn choice_button<'a, Message: Clone + 'a>(
    content: Element<'a, Message>,
    selected: bool,
    message: Message,
    enabled: bool,
) -> Element<'a, Message> {
    button(content)
        .padding([6, 10])
        .on_press_maybe(enabled.then_some(message))
        .style(move |_, status| {
            let (background, text_color) = match (selected, status) {
                (true, button::Status::Disabled) => (LINE, MUTED),
                (true, _) => (JADE, ON_ACCENT),
                (false, button::Status::Hovered | button::Status::Pressed) => (LINE, TEXT),
                (false, _) => (INSET, MUTED),
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color,
                border: border::rounded(8),
                ..button::Style::default()
            }
        })
        .into()
}

/// Fondo hundido para agrupar botones.
#[cfg(target_os = "linux")]
pub(crate) fn inset<'a, Message: Clone + 'a>(
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(content)
        .padding(4)
        .style(|_| container::Style {
            background: Some(Background::Color(INSET)),
            border: border::rounded(11),
            ..container::Style::default()
        })
        .into()
}

pub(crate) fn option_row<'a, Message: Clone + 'a>(
    label: &'a str,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    row![text(label).size(15), horizontal_space(), control]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
}

/// Selector de dos o más opciones, donde una está marcada.
pub(crate) fn segmented<'a, Message: Clone + 'a, T: Copy + PartialEq + 'a>(
    choices: &[(T, &'a str)],
    current: T,
    on_pick: impl Fn(T) -> Message,
    enabled: bool,
) -> Element<'a, Message> {
    let mut buttons = row![].spacing(4);
    for &(value, label) in choices {
        let selected = value == current;
        buttons = buttons.push(
            button(text(label).size(13))
                .padding([6, 10])
                .on_press_maybe(enabled.then(|| on_pick(value)))
                .style(move |_, status| {
                    let (background, text_color) = match (selected, status) {
                        (true, button::Status::Disabled) => (LINE, MUTED),
                        (true, _) => (JADE, ON_ACCENT),
                        (false, button::Status::Hovered) => (LINE, TEXT),
                        (false, _) => (INSET, MUTED),
                    };
                    button::Style {
                        background: Some(Background::Color(background)),
                        text_color,
                        border: border::rounded(8),
                        ..button::Style::default()
                    }
                }),
        );
    }
    container(buttons)
        .padding(4)
        .style(|_| container::Style {
            background: Some(Background::Color(INSET)),
            border: border::rounded(11),
            ..container::Style::default()
        })
        .into()
}
