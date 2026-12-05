#[cfg_attr(test, allow(dead_code))]
pub mod cache;
#[cfg_attr(test, allow(dead_code))]
pub mod consts;
pub mod data;
#[cfg_attr(test, allow(dead_code))]
pub mod utils;

use crate::status_bar::LinePart;
use zellij_tile::prelude::*;

pub type TipFn = fn(&ModeInfo) -> LinePart;

pub struct TipBody {
    pub short: TipFn,
    pub medium: TipFn,
    pub full: TipFn,
}
