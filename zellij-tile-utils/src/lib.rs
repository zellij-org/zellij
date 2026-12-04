#[macro_export]
macro_rules! rgb {
    ($a:expr) => {
        nu_ansi_term::Color::Rgb($a.0, $a.1, $a.2)
    };
}

#[macro_export]
macro_rules! palette_match {
    ($palette_color:expr) => {
        match $palette_color {
            PaletteColor::Rgb((r, g, b)) => nu_ansi_term::Color::Rgb(r, g, b),
            PaletteColor::EightBit(color) => nu_ansi_term::Color::Fixed(color),
        }
    };
}

#[macro_export]
macro_rules! style {
    ($fg:expr, $bg:expr) => {
        nu_ansi_term::Style::new()
            .fg(match $fg {
                PaletteColor::Rgb((r, g, b)) => nu_ansi_term::Color::Rgb(r, g, b),
                PaletteColor::EightBit(color) => nu_ansi_term::Color::Fixed(color),
            })
            .on(match $bg {
                PaletteColor::Rgb((r, g, b)) => nu_ansi_term::Color::Rgb(r, g, b),
                PaletteColor::EightBit(color) => nu_ansi_term::Color::Fixed(color),
            })
    };
}
