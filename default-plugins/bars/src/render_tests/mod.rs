mod compact_bar;
mod fixtures;
mod harness;
mod logic;
mod mode_hints;
mod status_bar;
mod tab_bar;

pub fn position_char(position: usize) -> char {
    char::from_digit((position % 36) as u32, 36).unwrap()
}
