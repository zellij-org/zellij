use zellij_utils::data::PaletteColor;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Paint {
    foreground: Option<PaletteColor>,
    bold: bool,
}

impl Paint {
    pub fn new() -> Self {
        Paint::default()
    }
    pub fn fg(mut self, color: PaletteColor) -> Self {
        self.foreground = Some(color);
        self
    }
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub fn paint<S: AsRef<str>>(&self, text: S) -> String {
        let text = text.as_ref();
        let mut parameters = vec![];
        if self.bold {
            parameters.push("1".to_owned());
        }
        match self.foreground {
            Some(PaletteColor::Rgb((r, g, b))) => {
                parameters.push(format!("38;2;{};{};{}", r, g, b))
            },
            Some(PaletteColor::EightBit(index)) => parameters.push(format!("38;5;{}", index)),
            None => {},
        }
        if parameters.is_empty() {
            text.to_owned()
        } else {
            format!("\u{1b}[{}m{}\u{1b}[0m", parameters.join(";"), text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_paint_leaves_the_text_alone() {
        assert_eq!(Paint::new().paint("abc"), "abc");
    }

    #[test]
    fn bold_and_colours_are_written_as_one_sequence_and_reset_after() {
        assert_eq!(Paint::new().bold().paint("a"), "\u{1b}[1ma\u{1b}[0m");
        assert_eq!(
            Paint::new()
                .fg(PaletteColor::Rgb((1, 2, 3)))
                .bold()
                .paint("a"),
            "\u{1b}[1;38;2;1;2;3ma\u{1b}[0m"
        );
        assert_eq!(
            Paint::new().fg(PaletteColor::EightBit(9)).paint("a"),
            "\u{1b}[38;5;9ma\u{1b}[0m"
        );
    }
}
