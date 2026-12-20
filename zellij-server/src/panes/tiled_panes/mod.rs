mod pane_resizer;
mod panes_to_hide;
mod stacked_panes;
mod tiled_pane_grid;

use crate::panes::kitty_graphics::KittyHostSupport;

#[cfg(test)]
#[path = "./unit/mock_pane.rs"]
mod pane_resizer_test_mock;

#[cfg(test)]
#[path = "./unit/pane_resizer_tests.rs"]
mod pane_resizer_tests;

use crate::resize_pty;
use tiled_pane_grid::{split, TiledPaneGrid, RESIZE_PERCENT};

use crate::{
    os_input_output::ServerOsApi,
    output::Output,
    panes::{ActivePanes, PaneId, ReplacePaneResult},
    plugins::PluginInstruction,
    tab::{pane_info_for_pane, pane_rect_for_pane, Pane, MIN_TERMINAL_HEIGHT, MIN_TERMINAL_WIDTH},
    thread_bus::ThreadSenders,
    ui::boundaries::Boundaries,
    ui::pane_contents_and_ui::PaneContentsAndUi,
    ClientId,
};
pub use panes_to_hide::CoveredPanes;
use panes_to_hide::PanesToHide;
use stacked_panes::StackedPanes;
use zellij_utils::{
    data::{
        BorderStyle, BorderStyleOverride, Direction, InputMode, LineStyle, ModeInfo, PaneInfo,
        Resize, ResizeStrategy, Style, Styling,
    },
    errors::prelude::*,
    input::{
        command::RunCommand,
        layout::{Run, RunPluginOrAlias, SplitDirection},
        options::PaneFrameStyle,
    },
    pane_size::{Offset, PaneGeom, Size, SizeInPixels, Viewport},
};

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::Instant,
};

fn pane_content_offset(position_and_size: &PaneGeom, viewport: &Viewport) -> (usize, usize) {
    // (columns_offset, rows_offset)
    // if the pane is not on the bottom or right edge on the screen, we need to reserve one space
    // from its content to leave room for the boundary between it and the next pane (if it doesn't
    // draw its own frame)
    let columns_offset = if position_and_size.x + position_and_size.cols.as_usize() < viewport.cols
    {
        1
    } else {
        0
    };
    let rows_offset = if position_and_size.y + position_and_size.rows.as_usize() < viewport.rows {
        1
    } else {
        0
    };
    (columns_offset, rows_offset)
}

pub struct TiledPanes {
    pub panes: BTreeMap<PaneId, Box<dyn Pane>>,
    live_views: crate::pane_mirror::SharedLiveViews,
    display_area: Rc<RefCell<Size>>,
    viewport: Rc<RefCell<Viewport>>,
    connected_clients: Rc<RefCell<HashSet<ClientId>>>,
    connected_clients_in_app: Rc<RefCell<HashMap<ClientId, bool>>>, // bool -> is_web_client
    client_display_slots: Rc<RefCell<HashMap<ClientId, usize>>>,
    mode_info: Rc<RefCell<HashMap<ClientId, ModeInfo>>>,
    character_cell_size: Rc<RefCell<Option<SizeInPixels>>>,
    stacked_resize: Rc<RefCell<bool>>,
    reserved_top_rows: Rc<RefCell<HashMap<PaneId, usize>>>,
    default_mode: InputMode,
    style: Style,
    session_is_mirrored: bool,
    active_panes: ActivePanes,
    pane_frame_style: PaneFrameStyle,
    panes_to_hide: PanesToHide,
    /// Where each pane was the last time the covered panes took part in the layout, clear of
    /// them. Once they are covered, a pane of a fixed size can slide into their space from
    /// either side, and this is what says which.
    places_beside_covered_panes: HashMap<PaneId, PaneGeom>,
    fullscreen_is_active: Option<PaneId>,
    fullscreen_covers_ui: Rc<RefCell<bool>>,
    senders: ThreadSenders,
    window_title: Option<String>,
    client_id_to_boundaries: HashMap<ClientId, Boundaries>,
    tombstones_before_increase: Option<(PaneId, Vec<HashMap<PaneId, PaneGeom>>)>,
    tombstones_before_decrease: Option<(PaneId, Vec<HashMap<PaneId, PaneGeom>>)>,
    dimmed_clients: HashSet<ClientId>,
    panes_with_logged_render_errors: HashSet<PaneId>,
}

impl TiledPanes {
    #[allow(clippy::too_many_arguments)]
    pub fn set_live_views(&mut self, live_views: crate::pane_mirror::SharedLiveViews) {
        self.live_views = live_views;
    }
    pub fn new(
        display_area: Rc<RefCell<Size>>,
        viewport: Rc<RefCell<Viewport>>,
        connected_clients: Rc<RefCell<HashSet<ClientId>>>,
        connected_clients_in_app: Rc<RefCell<HashMap<ClientId, bool>>>, // bool -> is_web_client
        client_display_slots: Rc<RefCell<HashMap<ClientId, usize>>>,
        mode_info: Rc<RefCell<HashMap<ClientId, ModeInfo>>>,
        character_cell_size: Rc<RefCell<Option<SizeInPixels>>>,
        stacked_resize: Rc<RefCell<bool>>,
        reserved_top_rows: Rc<RefCell<HashMap<PaneId, usize>>>,
        fullscreen_covers_ui: Rc<RefCell<bool>>,
        session_is_mirrored: bool,
        pane_frame_style: PaneFrameStyle,
        default_mode: InputMode,
        style: Style,
        os_api: Box<dyn ServerOsApi>,
        senders: ThreadSenders,
    ) -> Self {
        TiledPanes {
            panes: BTreeMap::new(),
            live_views: Default::default(),
            display_area,
            viewport,
            connected_clients,
            connected_clients_in_app,
            client_display_slots,
            mode_info,
            character_cell_size,
            stacked_resize,
            reserved_top_rows,
            default_mode,
            style,
            session_is_mirrored,
            active_panes: ActivePanes::new(&os_api),
            pane_frame_style,
            panes_to_hide: PanesToHide::default(),
            places_beside_covered_panes: HashMap::new(),
            fullscreen_is_active: None,
            fullscreen_covers_ui,
            senders,
            window_title: None,
            client_id_to_boundaries: HashMap::new(),
            tombstones_before_increase: None,
            tombstones_before_decrease: None,
            dimmed_clients: HashSet::new(),
            panes_with_logged_render_errors: HashSet::new(),
        }
    }
    pub fn set_client_dimmed(&mut self, client_id: ClientId, dimmed: bool) {
        if dimmed {
            self.dimmed_clients.insert(client_id);
        } else {
            self.dimmed_clients.remove(&client_id);
        }
        self.set_force_render();
    }
    pub fn add_pane_with_existing_geom(&mut self, pane_id: PaneId, mut pane: Box<dyn Pane>) {
        if self.pane_frame_style.draws_full_frames() {
            pane.set_content_offset(Offset::frame(1));
        }
        self.panes.insert(pane_id, pane);
    }
    pub fn replace_active_pane(
        &mut self,
        pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> ReplacePaneResult {
        let Some(active_pane_id) = self.active_panes.get(&client_id).copied() else {
            log::error!("No active pane to replace for client {}", client_id);
            return Err(pane);
        };
        self.replace_pane(active_pane_id, pane)
    }
    pub fn replace_pane(
        &mut self,
        pane_id: PaneId,
        mut with_pane: Box<dyn Pane>,
    ) -> ReplacePaneResult {
        let with_pane_id = with_pane.pid();
        let Some(removed_pane) = self.panes.remove(&pane_id) else {
            log::error!("Cannot replace pane {:?}: pane not found", pane_id);
            return Err(with_pane);
        };
        if self.pane_frame_style.draws_full_frames() && !with_pane.borderless() {
            with_pane.set_content_offset(Offset::frame(1));
        }
        let removed_pane_geom = removed_pane.position_and_size();
        let removed_pane_geom_override = removed_pane.geom_override();
        with_pane.set_geom(removed_pane_geom);
        match removed_pane_geom_override {
            Some(geom_override) => with_pane.set_geom_override(geom_override),
            None => with_pane.reset_size_and_position_override(),
        };
        self.panes.insert(with_pane_id, with_pane);
        // The replacement inherits the removed pane's geom_override (above);
        // if the removed pane was the fullscreen pane, retarget the fullscreen
        // bookkeeping so unset_fullscreen can later reset the override on the
        // pane that actually carries it.
        if self.fullscreen_is_active == Some(pane_id) {
            self.fullscreen_is_active = Some(with_pane_id);
        }
        self.panes_to_hide
            .replace_beneath_fullscreen(&pane_id, with_pane_id);

        self.move_clients_between_panes(pane_id, with_pane_id);
        self.active_panes.retarget_last_pane(pane_id, with_pane_id);
        self.reapply_pane_frames();
        Ok(removed_pane)
    }
    pub fn insert_pane(
        &mut self,
        pane_id: PaneId,
        pane: Box<dyn Pane>,
        client_id: Option<ClientId>,
    ) -> Option<Box<dyn Pane>> {
        let should_relayout = true;
        self.add_pane(pane_id, pane, should_relayout, client_id)
    }
    pub fn set_pane_logical_position(&mut self, pane_id: PaneId, logical_position: usize) {
        if let Some(pane) = self.panes.get_mut(&pane_id) {
            let mut position_and_size = pane.position_and_size();
            position_and_size.logical_position = Some(logical_position);
            pane.set_geom(position_and_size);
        }
    }
    pub fn insert_pane_without_relayout(
        &mut self,
        pane_id: PaneId,
        pane: Box<dyn Pane>,
        client_id: Option<ClientId>,
    ) -> Option<Box<dyn Pane>> {
        let should_relayout = false;
        self.add_pane(pane_id, pane, should_relayout, client_id)
    }
    pub fn has_room_for_new_pane(&mut self) -> bool {
        let cursor_height_width_ratio = self.cursor_height_width_ratio();
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let has_room_for_new_pane = pane_grid
            .find_room_for_new_pane(cursor_height_width_ratio)
            .is_some();
        has_room_for_new_pane || pane_grid.has_room_for_new_stacked_pane() || self.panes.is_empty()
    }
    pub fn room_left_in_stack_of_pane_id(&mut self, pane_id: &PaneId) -> Option<usize> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.room_left_in_stack_of_pane_id(pane_id)
    }

    pub fn assign_geom_for_pane_with_run(&mut self, run: Option<Run>) {
        // here we're removing the first pane we find with this run instruction and re-adding it so
        // that it gets a new geom similar to how it would when being added to the tab originally
        if let Some(pane_id) = self
            .panes
            .iter()
            .find_map(|(pid, p)| {
                if Run::fills_same_layout_slot(p.invoked_with(), &run) {
                    Some(pid)
                } else {
                    None
                }
            })
            .copied()
        {
            if let Some(mut pane) = self.panes.remove(&pane_id) {
                // we must strip the logical position here because it's likely a straggler from
                // this pane's previous tab and would cause chaos if considered in the new one
                let mut pane_geom = pane.position_and_size();
                pane_geom.logical_position = None;
                pane.set_geom(pane_geom);
                self.add_pane_with_existing_geom(pane.pid(), pane);
            }
        }
    }
    pub fn add_pane_to_stack(
        &mut self,
        pane_id_in_stack: &PaneId,
        mut pane: Box<dyn Pane>,
    ) -> Option<Box<dyn Pane>> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        match pane_grid.make_room_in_stack_of_pane_id_for_pane(pane_id_in_stack) {
            Ok(new_pane_geom) => {
                pane.set_geom(new_pane_geom);
                self.panes.insert(pane.pid(), pane);
                self.set_force_render();
                None
            },
            Err(_e) => {
                let should_relayout = false;
                self.add_pane_without_stacked_resize(pane.pid(), pane, should_relayout)
            },
        }
    }
    fn add_pane(
        &mut self,
        pane_id: PaneId,
        pane: Box<dyn Pane>,
        should_relayout: bool,
        client_id: Option<ClientId>,
    ) -> Option<Box<dyn Pane>> {
        if self.panes.is_empty() {
            self.panes.insert(pane_id, pane);
            return None;
        }
        let stacked_resize = { *self.stacked_resize.borrow() };

        if let Some(client_id) = client_id {
            if stacked_resize && self.is_connected(&client_id) {
                return self.add_pane_with_stacked_resize(
                    pane_id,
                    pane,
                    should_relayout,
                    client_id,
                );
            }
        }
        self.add_pane_without_stacked_resize(pane_id, pane, should_relayout)
    }
    fn add_pane_without_stacked_resize(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        should_relayout: bool,
    ) -> Option<Box<dyn Pane>> {
        let cursor_height_width_ratio = self.cursor_height_width_ratio();
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let pane_id_and_split_direction =
            pane_grid.find_room_for_new_pane(cursor_height_width_ratio);
        match pane_id_and_split_direction {
            Some((pane_id_to_split, split_direction)) => {
                let Some(pane_to_split) = self.panes.get_mut(&pane_id_to_split) else {
                    log::error!("Pane to split {:?} not found", pane_id_to_split);
                    return Some(pane);
                };
                let size_of_both_panes = pane_to_split.position_and_size();
                match split(split_direction, &size_of_both_panes) {
                    Some((first_geom, second_geom)) => {
                        pane_to_split.set_geom(first_geom);
                        pane.set_geom(second_geom);
                        self.panes.insert(pane_id, pane);
                        if should_relayout {
                            self.relayout(!split_direction);
                        }
                        None
                    },
                    None => {
                        log::error!("Failed to split pane {:?}", pane_id_to_split);
                        Some(pane)
                    },
                }
            },
            None => match pane_grid.make_room_in_stack_for_pane() {
                Ok(new_pane_geom) => {
                    pane.set_geom(new_pane_geom);
                    self.panes.insert(pane_id, pane);
                    self.expand_pane_in_stack(pane_id);
                    None
                },
                Err(e) => {
                    log::error!("Failed to add pane to stack: {:?}", e);
                    Some(pane)
                },
            },
        }
    }
    fn add_pane_with_stacked_resize(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        should_relayout: bool,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let cursor_height_width_ratio = self.cursor_height_width_ratio();
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let Some(active_pane_id) = self.active_panes.get(&client_id) else {
            log::error!("Could not find active pane id for client_id");
            return self.add_pane_without_stacked_resize(pane_id, pane, should_relayout);
        };
        if pane_grid
            .get_pane_geom(active_pane_id)
            .map(|p| p.is_stacked())
            .unwrap_or(false)
        {
            // try to add the pane to the stack of the active pane
            match pane_grid.make_room_in_stack_of_pane_id_for_pane(active_pane_id) {
                Ok(new_pane_geom) => {
                    pane.set_geom(new_pane_geom);
                    self.panes.insert(pane_id, pane);

                    self.expand_pane_in_stack(pane_id);
                    return None;
                },
                Err(_e) => {
                    return self.add_pane_without_stacked_resize(pane_id, pane, should_relayout);
                },
            }
        }
        let pane_id_and_split_direction =
            pane_grid.split_pane(active_pane_id, cursor_height_width_ratio);
        match pane_id_and_split_direction {
            Some((pane_id_to_split, split_direction)) => {
                let Some(pane_to_split) = self.panes.get_mut(&pane_id_to_split) else {
                    log::error!("Pane to split {:?} not found", pane_id_to_split);
                    return Some(pane);
                };
                let size_of_both_panes = pane_to_split.position_and_size();
                match split(split_direction, &size_of_both_panes) {
                    Some((first_geom, second_geom)) => {
                        pane_to_split.set_geom(first_geom);
                        pane.set_geom(second_geom);
                        self.panes.insert(pane_id, pane);
                        if should_relayout {
                            self.relayout(!split_direction);
                        }
                        None
                    },
                    None => {
                        log::error!("Failed to split pane {:?}", pane_id_to_split);
                        Some(pane)
                    },
                }
            },
            None => {
                let newly_stacked = pane_grid.make_pane_stacked(active_pane_id).is_ok();
                match pane_grid.make_room_in_stack_of_pane_id_for_pane(active_pane_id) {
                    Ok(new_pane_geom) => {
                        pane.set_geom(new_pane_geom);
                        self.panes.insert(pane_id, pane);
                        None
                    },
                    Err(_e) => {
                        if newly_stacked {
                            pane_grid.unstack_pane(active_pane_id);
                        }
                        self.add_pane_without_stacked_resize(pane_id, pane, should_relayout)
                    },
                }
            },
        }
    }
    pub fn add_pane_to_stack_of_active_pane(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let Some(active_pane_id) = self.active_panes.get(&client_id) else {
            log::error!("Could not find active pane id for client_id");
            return Some(pane);
        };
        let pane_id_is_stacked = pane_grid
            .get_pane_geom(active_pane_id)
            .map(|p| p.is_stacked())
            .unwrap_or(false);
        let newly_stacked =
            !pane_id_is_stacked && pane_grid.make_pane_stacked(&active_pane_id).is_ok();
        match pane_grid.make_room_in_stack_of_pane_id_for_pane(active_pane_id) {
            Ok(new_pane_geom) => {
                pane.set_geom(new_pane_geom);
                self.panes.insert(pane_id, pane);
                self.set_force_render();
                None
            },
            Err(e) => {
                if newly_stacked {
                    pane_grid.unstack_pane(active_pane_id);
                }
                log::error!("Failed to add pane to stack: {}", e);
                Some(pane)
            },
        }
    }
    pub fn add_pane_to_stack_of_pane_id(
        &mut self,
        pane_id: PaneId,
        mut pane: Box<dyn Pane>,
        root_pane_id: PaneId,
    ) -> Option<Box<dyn Pane>> {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let pane_id_is_stacked = pane_grid
            .get_pane_geom(&root_pane_id)
            .map(|p| p.is_stacked())
            .unwrap_or(false);
        let mut newly_stacked = false;
        if !pane_id_is_stacked {
            match pane_grid.make_pane_stacked(&root_pane_id) {
                Ok(()) => newly_stacked = true,
                Err(e) => log::error!("Failed to make pane stacked: {:?}", e),
            }
        }
        match pane_grid.make_room_in_stack_of_pane_id_for_pane(&root_pane_id) {
            Ok(new_pane_geom) => {
                pane.set_geom(new_pane_geom);
                self.panes.insert(pane_id, pane);
                self.set_force_render();
                None
            },
            Err(e) => {
                if newly_stacked {
                    pane_grid.unstack_pane(&root_pane_id);
                }
                log::error!("Failed to add pane to stack: {}", e);
                Some(pane)
            },
        }
    }
    pub fn fixed_pane_geoms(&self) -> Vec<Viewport> {
        self.panes
            .values()
            .filter_map(|p| {
                let geom = p.position_and_size();
                if geom.cols.is_fixed() || geom.rows.is_fixed() {
                    Some(geom.into())
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn borderless_pane_geoms(&self) -> Vec<Viewport> {
        self.panes
            .values()
            .filter_map(|p| {
                let geom = p.position_and_size();
                if p.borderless() {
                    Some(geom.into())
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn non_selectable_pane_geoms_inside_viewport(&self) -> Vec<Viewport> {
        self.panes
            .values()
            .filter_map(|p| {
                let geom = p.position_and_size();
                // a borderless plugin pane is part of the ui (eg. the tab-bar or the status-bar)
                // and so is offset out of the viewport just like a non-selectable pane - we cannot
                // rely on selectability alone here, because a plugin only reports it once it has
                // loaded, and until then we'd be calculating (and sending to the pty) wrong sizes
                // for the other panes in this tab
                let is_ui_pane =
                    !p.selectable() || (p.borderless() && matches!(p.pid(), PaneId::Plugin(_)));
                // a collapsed pane holds no space, so it must not shrink the viewport either,
                // or the panes that grew over it would be sized as if it were still there
                if self.panes_to_hide.is_covered(&p.pid()) {
                    return None;
                }
                if is_ui_pane && is_inside_viewport(&self.viewport.borrow(), p) {
                    Some(geom.into())
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn first_selectable_pane_id(&self) -> Option<PaneId> {
        self.panes
            .iter()
            .filter(|(_id, pane)| pane.selectable())
            .map(|(id, _)| id.to_owned())
            .next()
    }
    pub fn pane_ids(&self) -> impl Iterator<Item = &PaneId> {
        self.panes.keys()
    }
    pub fn rendered_pane_ids(&self) -> Vec<PaneId> {
        self.panes
            .iter()
            .filter(|(pane_id, pane)| {
                if self.panes_to_hide.contains(pane_id) {
                    return false;
                }
                let geom = pane.current_geom();
                !(geom.is_stacked() && geom.rows.is_fixed())
            })
            .map(|(pane_id, _pane)| *pane_id)
            .collect()
    }
    pub fn resize_pty_all_panes(&mut self) -> Result<()> {
        for pane in self.panes.values_mut() {
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size)
                .with_context(|| format!("failed to resize PTY in pane {:?}", pane.pid()))
                .non_fatal();
        }
        Ok(())
    }
    pub fn relayout(&mut self, direction: SplitDirection) {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        match direction {
            SplitDirection::Horizontal => {
                pane_grid.layout(direction, (*self.display_area.borrow()).cols)
            },
            SplitDirection::Vertical => {
                pane_grid.layout(direction, (*self.display_area.borrow()).rows)
            },
        }
        .or_else(|e| Err(anyError::msg(e)))
        .with_context(|| format!("{:?} relayout of tab failed", direction))
        .non_fatal();

        self.set_pane_frames(self.pane_frame_style);
    }
    pub fn reapply_pane_frames(&mut self) {
        // same as set_pane_frames except it reapplies the current situation
        self.set_pane_frames(self.pane_frame_style);
    }
    fn multi_member_stack_ids(&self) -> HashSet<usize> {
        let mut counts = HashMap::new();
        for (id, pane) in &self.panes {
            if !self.panes_to_hide.contains(id) {
                if let Some(stack_id) = pane.current_geom().stacked {
                    *counts.entry(stack_id).or_insert(0) += 1;
                }
            }
        }
        counts
            .into_iter()
            .filter_map(|(id, count)| (count > 1).then_some(id))
            .collect()
    }
    pub fn set_pane_frames(&mut self, pane_frame_style: PaneFrameStyle) {
        self.pane_frame_style = pane_frame_style;
        let draws_full_frames = pane_frame_style.draws_full_frames();
        let draws_titles = pane_frame_style.draws_titles();
        let single_selectable_tiled_pane = self
            .panes
            .values()
            .filter(|p| p.selectable() && !p.borderless())
            .count()
            == 1;
        let viewport = *self.viewport.borrow();
        let no_ui_fullscreen_pane_id = if *self.fullscreen_covers_ui.borrow() {
            self.fullscreen_is_active
        } else {
            None
        };
        let position_and_sizes_of_stacks = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .positions_and_sizes_of_all_stacks()
                .unwrap_or_else(|| Default::default())
        };
        let multi_member_stack_ids = self.multi_member_stack_ids();
        let reserved_top_rows = if self.fullscreen_is_active.is_some() {
            HashMap::new()
        } else {
            self.reserved_top_rows.borrow().clone()
        };
        for pane in self.panes.values_mut() {
            if no_ui_fullscreen_pane_id == Some(pane.pid()) {
                pane.set_frame(false);
                pane.set_content_offset(Offset::default());
                resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
                continue;
            }
            if !pane.borderless() {
                pane.set_frame(draws_full_frames);
            }

            let pane_viewport = &viewport;
            let reserved_rows = reserved_top_rows.get(&pane.pid()).copied().unwrap_or(0);

            #[allow(clippy::if_same_then_else)]
            if reserved_rows > 0 {
                if draws_full_frames && !pane.borderless() {
                    pane.set_content_offset(Offset {
                        top: 1 + reserved_rows,
                        bottom: 1,
                        left: 1,
                        right: 1,
                    });
                } else {
                    let position_and_size = pane.current_geom();
                    let (pane_columns_offset, pane_rows_offset) =
                        pane_content_offset(&position_and_size, pane_viewport);
                    let visible_member_title_rows = if draws_full_frames { 1 } else { 0 };
                    pane.set_content_offset(Offset {
                        top: visible_member_title_rows + reserved_rows,
                        bottom: pane_rows_offset,
                        left: 0,
                        right: pane_columns_offset,
                    });
                }
            } else if draws_full_frames && !pane.borderless() {
                pane.set_content_offset(Offset::frame(1));
            } else if draws_full_frames && pane.borderless() {
                pane.set_content_offset(Offset::default());
            } else if !is_inside_viewport(pane_viewport, pane) {
                pane.set_content_offset(Offset::default());
            } else {
                let mut position_and_size = pane.current_geom();
                let is_stacked = position_and_size.is_stacked();
                let is_flexible = !position_and_size.rows.is_fixed();
                let is_one_liner_in_stack = is_stacked && !is_flexible;
                let pane_is_borderless = pane.borderless();
                if let Some(position_and_size_of_stack) = position_and_size
                    .stacked
                    .and_then(|s_id| position_and_sizes_of_stacks.get(&s_id))
                {
                    position_and_size = *position_and_size_of_stack;
                };
                let (pane_columns_offset, pane_rows_offset) =
                    pane_content_offset(&position_and_size, pane_viewport);
                let reserve_title_row = if draws_titles {
                    !pane_is_borderless && !single_selectable_tiled_pane && !is_one_liner_in_stack
                } else {
                    is_stacked
                        && is_flexible
                        && pane
                            .current_geom()
                            .stacked
                            .is_some_and(|id| multi_member_stack_ids.contains(&id))
                };
                if reserve_title_row {
                    pane.set_content_offset(Offset::shift_right_top_and_bottom(
                        pane_columns_offset,
                        1,
                        pane_rows_offset,
                    ));
                } else {
                    pane.set_content_offset(Offset::shift(pane_rows_offset, pane_columns_offset));
                }
            }

            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
        }
        self.reset_boundaries();
    }
    pub fn can_split_pane_horizontally(&mut self, client_id: ClientId) -> bool {
        match self.active_panes.get(&client_id).copied() {
            Some(active_pane_id) => self.can_split_pane_id_horizontally(active_pane_id),
            None => false,
        }
    }
    pub fn can_split_pane_id_horizontally(&mut self, active_pane_id: PaneId) -> bool {
        if let Some(active_pane) = self.panes.get_mut(&active_pane_id) {
            let mut full_pane_size = active_pane.position_and_size();

            if full_pane_size.is_stacked() {
                let Some(position_and_size_of_stack) =
                    StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                        .position_and_size_of_stack(&active_pane_id)
                else {
                    log::error!("Failed to find position and size of stack");
                    return false;
                };
                full_pane_size = position_and_size_of_stack;
            }

            if full_pane_size.rows.as_usize() < MIN_TERMINAL_HEIGHT * 2 {
                return false;
            } else {
                return split(SplitDirection::Horizontal, &full_pane_size).is_some();
            }
        }
        false
    }
    pub fn can_split_pane_vertically(&mut self, client_id: ClientId) -> bool {
        match self.active_panes.get(&client_id).copied() {
            Some(active_pane_id) => self.can_split_pane_id_vertically(active_pane_id),
            None => false,
        }
    }
    pub fn can_split_pane_id_vertically(&mut self, active_pane_id: PaneId) -> bool {
        if let Some(active_pane) = self.panes.get_mut(&active_pane_id) {
            let mut full_pane_size = active_pane.position_and_size();

            if full_pane_size.is_stacked() {
                let Some(position_and_size_of_stack) =
                    StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                        .position_and_size_of_stack(&active_pane_id)
                else {
                    log::error!("Failed to find position and size of stack");
                    return false;
                };
                full_pane_size = position_and_size_of_stack;
            }

            if full_pane_size.cols.as_usize() < MIN_TERMINAL_WIDTH * 2 {
                return false;
            }
            return split(SplitDirection::Vertical, &full_pane_size).is_some();
        }
        false
    }
    pub fn split_pane_horizontally(
        &mut self,
        pid: PaneId,
        new_pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let Some(active_pane_id) = self.active_panes.get(&client_id).copied() else {
            log::error!("No active pane to split for client {}", client_id);
            return Some(new_pane);
        };
        self.split_pane_id_horizontally(pid, new_pane, active_pane_id)
    }
    pub fn split_pane_id_horizontally(
        &mut self,
        pid: PaneId,
        mut new_pane: Box<dyn Pane>,
        active_pane_id: PaneId,
    ) -> Option<Box<dyn Pane>> {
        let Some(mut full_pane_size) = self
            .panes
            .get(&active_pane_id)
            .map(|p| p.position_and_size())
        else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if full_pane_size.is_stacked() {
            match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .position_and_size_of_stack(&active_pane_id)
            {
                Some(position_and_size_of_stack) => {
                    full_pane_size = position_and_size_of_stack;
                },
                None => {
                    log::error!("Failed to find position and size of stack");
                },
            }
        }
        let Some(active_pane) = self.panes.get_mut(&active_pane_id) else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if let Some((top_winsize, bottom_winsize)) =
            split(SplitDirection::Horizontal, &full_pane_size)
        {
            if active_pane.position_and_size().is_stacked() {
                match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                    .resize_panes_in_stack(&active_pane_id, top_winsize)
                {
                    Ok(_) => {},
                    Err(e) => {
                        log::error!("Failed to resize stack: {}", e);
                    },
                }
            } else {
                active_pane.set_geom(top_winsize);
            }
            new_pane.set_geom(bottom_winsize);
            self.panes.insert(pid, new_pane);
            self.relayout(SplitDirection::Vertical);
            None
        } else {
            log::error!("Failed to split pane {:?}", active_pane_id);
            Some(new_pane)
        }
    }
    pub fn split_pane_vertically(
        &mut self,
        pid: PaneId,
        new_pane: Box<dyn Pane>,
        client_id: ClientId,
    ) -> Option<Box<dyn Pane>> {
        let Some(active_pane_id) = self.active_panes.get(&client_id).copied() else {
            log::error!("No active pane to split for client {}", client_id);
            return Some(new_pane);
        };
        self.split_pane_id_vertically(pid, new_pane, active_pane_id)
    }
    pub fn split_pane_id_vertically(
        &mut self,
        pid: PaneId,
        mut new_pane: Box<dyn Pane>,
        active_pane_id: PaneId,
    ) -> Option<Box<dyn Pane>> {
        let Some(mut full_pane_size) = self
            .panes
            .get(&active_pane_id)
            .map(|p| p.position_and_size())
        else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if full_pane_size.is_stacked() {
            match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .position_and_size_of_stack(&active_pane_id)
            {
                Some(position_and_size_of_stack) => {
                    full_pane_size = position_and_size_of_stack;
                },
                None => {
                    log::error!("Failed to find position and size of stack");
                },
            }
        }
        let Some(active_pane) = self.panes.get_mut(&active_pane_id) else {
            log::error!("Pane to split {:?} not found", active_pane_id);
            return Some(new_pane);
        };
        if let Some((left_winsize, right_winsize)) =
            split(SplitDirection::Vertical, &full_pane_size)
        {
            if active_pane.position_and_size().is_stacked() {
                match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                    .resize_panes_in_stack(&active_pane_id, left_winsize)
                {
                    Ok(_) => {},
                    Err(e) => {
                        log::error!("Failed to resize stack: {}", e);
                    },
                }
            } else {
                active_pane.set_geom(left_winsize);
            }
            new_pane.set_geom(right_winsize);
            self.panes.insert(pid, new_pane);
            self.relayout(SplitDirection::Horizontal);
            None
        } else {
            log::error!("Failed to split pane {:?}", active_pane_id);
            Some(new_pane)
        }
    }
    pub fn focus_pane_for_all_clients(&mut self, pane_id: PaneId) {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        for client_id in connected_clients {
            if self
                .panes
                .get(&pane_id)
                .map(|p| p.current_geom().is_stacked())
                .unwrap_or(false)
            {
                let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                    .expand_pane(&pane_id);
            }
            self.focus_pane(pane_id, client_id);
        }
        self.set_force_render();
        self.reapply_pane_frames();
    }
    pub fn pane_ids_in_stack_of_pane_id(&mut self, pane_id: &PaneId) -> Vec<PaneId> {
        if let Some(stack_id) = self
            .panes
            .get(pane_id)
            .and_then(|p| p.position_and_size().stacked)
        {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .pane_ids_in_stack(stack_id)
        } else {
            vec![]
        }
    }
    pub fn focus_pane_for_all_clients_in_stack(&mut self, pane_id: PaneId, stack_id: usize) {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        let pane_ids_in_stack = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .pane_ids_in_stack(stack_id)
        };
        if self
            .panes
            .get(&pane_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&pane_id);
        }
        for client_id in connected_clients {
            if self
                .active_panes
                .get(&client_id)
                .map(|p_id| pane_ids_in_stack.contains(p_id))
                .unwrap_or(false)
            {
                self.active_panes
                    .insert(client_id, pane_id, &mut self.panes);
                self.set_pane_active_at(pane_id);
            }
        }
        self.set_force_render();
        self.reapply_pane_frames();
    }
    pub fn reapply_pane_focus(&mut self) {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        let mut stack_ids_to_pane_ids_to_expand = vec![];
        for client_id in connected_clients {
            match &self.active_panes.get(&client_id).copied() {
                Some(pane_id) => {
                    if let Some(stack_id) = self
                        .panes
                        .get(&pane_id)
                        .and_then(|p| p.current_geom().stacked)
                    {
                        stack_ids_to_pane_ids_to_expand.push((stack_id, *pane_id));
                    }
                    self.active_panes
                        .insert(client_id, *pane_id, &mut self.panes);
                    self.set_pane_active_at(*pane_id);
                },
                None => {
                    if let Some(first_pane_id) = self.first_selectable_pane_id() {
                        let pane_id = first_pane_id;
                        if let Some(stack_id) = self
                            .panes
                            .get(&pane_id)
                            .and_then(|p| p.current_geom().stacked)
                        {
                            stack_ids_to_pane_ids_to_expand.push((stack_id, pane_id));
                        }
                        self.active_panes
                            .insert(client_id, pane_id, &mut self.panes);
                        self.set_pane_active_at(pane_id);
                    }
                },
            }
        }
        for (stack_id, pane_id) in stack_ids_to_pane_ids_to_expand {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&pane_id);
            self.focus_pane_for_all_clients_in_stack(pane_id, stack_id);
        }
        self.set_force_render();
        self.reapply_pane_frames();
    }
    pub fn expand_pane_in_stack(&mut self, pane_id: PaneId) -> Vec<PaneId> {
        // returns all pane ids in stack
        match StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .expand_pane(&pane_id)
        {
            Ok(all_panes_in_stack) => {
                let connected_clients: Vec<ClientId> =
                    self.connected_clients.borrow().iter().copied().collect();
                for client_id in connected_clients {
                    if let Some(focused_pane_id_for_client) =
                        self.active_panes.get(&client_id).copied()
                    {
                        if all_panes_in_stack.contains(&focused_pane_id_for_client) {
                            if focused_pane_id_for_client != pane_id {
                                self.active_panes
                                    .set_last_pane(client_id, focused_pane_id_for_client);
                            }
                            self.active_panes
                                .insert(client_id, pane_id, &mut self.panes);
                            self.set_pane_active_at(pane_id);
                        }
                    }
                }
                self.set_force_render();
                self.reapply_pane_frames();
                all_panes_in_stack
            },
            Err(e) => {
                log::error!("Failed to expand pane in stack: {:?}", e);
                vec![]
            },
        }
    }
    pub fn focus_pane(&mut self, pane_id: PaneId, client_id: ClientId) {
        let pane_is_selectable = self
            .panes
            .get(&pane_id)
            .map(|p| p.selectable())
            .unwrap_or(false);
        if !pane_is_selectable {
            log::error!("Cannot focus pane {:?} as it is not selectable!", pane_id);
            return;
        }
        if self.panes_to_hide.is_covered(&pane_id) && self.fullscreen_is_active != Some(pane_id) {
            log::error!("Cannot focus pane {:?} as it is collapsed!", pane_id);
            return;
        }
        if let Some(focused_pane) = self.active_panes.get(&client_id).copied() {
            if pane_id != focused_pane {
                self.active_panes.set_last_pane(client_id, focused_pane);
            }
        }
        if self.panes_to_hide.contains(&pane_id) {
            // this means there is a fullscreen pane that is not the current pane, let's unset it
            // before changing focus
            self.unset_fullscreen();
        }
        if let Some(stack_id) = self
            .panes
            .get(&pane_id)
            .and_then(|p| p.current_geom().stacked)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&pane_id);
            self.focus_pane_for_all_clients_in_stack(pane_id, stack_id);
            self.reapply_pane_frames();
        }
        self.active_panes
            .insert(client_id, pane_id, &mut self.panes);
        if self.session_is_mirrored {
            // move all clients
            let connected_clients: Vec<ClientId> =
                self.connected_clients.borrow().iter().copied().collect();
            for client_id in connected_clients {
                self.active_panes
                    .insert(client_id, pane_id, &mut self.panes);
            }
        }
        self.reset_boundaries();
    }
    pub fn focus_pane_if_exists(&mut self, pane_id: PaneId, client_id: ClientId) -> Result<()> {
        if self.panes.get(&pane_id).is_some() {
            self.focus_pane(pane_id, client_id);
            Ok(())
        } else {
            Err(anyhow!("Pane not found"))
        }
    }
    pub fn focus_pane_at_position(&mut self, position_and_size: PaneGeom, client_id: ClientId) {
        if let Some(pane_id) = self
            .panes
            .iter()
            .find(|(_pid, pane)| pane.position_and_size() == position_and_size)
            .map(|(pid, _p)| *pid)
        {
            if let Some(currently_active_pane_id) = self.active_panes.get(&client_id) {
                let prev_geom = {
                    if let Some(currently_focused_pane) =
                        self.panes.get_mut(currently_active_pane_id)
                    {
                        let prev_geom = currently_focused_pane.position_and_size();
                        currently_focused_pane.set_geom(position_and_size);
                        Some(prev_geom)
                    } else {
                        None
                    }
                };
                if let Some(prev_geom) = prev_geom {
                    if let Some(previous_pane) = self.panes.get_mut(&pane_id) {
                        previous_pane.set_geom(prev_geom);
                        self.reset_boundaries();
                    }
                }
            }
        }
    }
    pub fn focus_pane_if_client_not_focused(&mut self, pane_id: PaneId, client_id: ClientId) {
        match self.active_panes.get(&client_id) {
            Some(already_focused_pane_id) => self.focus_pane(*already_focused_pane_id, client_id),
            None => self.focus_pane(pane_id, client_id),
        }
    }
    pub fn clear_active_panes(&mut self) {
        self.active_panes.clear(&mut self.panes);
        self.reset_boundaries();
    }
    pub fn first_active_pane_id(&self) -> Option<PaneId> {
        self.connected_clients
            .borrow()
            .iter()
            .next()
            .and_then(|first_client_id| self.active_panes.get(first_client_id).copied())
    }
    pub fn focused_pane_id(&self, client_id: ClientId) -> Option<PaneId> {
        self.active_panes.get(&client_id).copied()
    }
    #[allow(clippy::borrowed_box)]
    pub fn get_pane(&self, pane_id: PaneId) -> Option<&Box<dyn Pane>> {
        self.panes.get(&pane_id)
    }
    pub fn get_pane_mut(&mut self, pane_id: PaneId) -> Option<&mut Box<dyn Pane>> {
        self.panes.get_mut(&pane_id)
    }
    pub fn get_active_pane_id(&self, client_id: ClientId) -> Option<PaneId> {
        self.active_panes.get(&client_id).copied()
    }
    pub fn get_last_pane_id(&self, client_id: ClientId) -> Option<PaneId> {
        self.active_panes.get_last(&client_id).copied()
    }
    pub fn panes_contain(&self, pane_id: &PaneId) -> bool {
        self.panes.contains_key(pane_id)
    }
    pub fn set_force_render(&mut self) {
        for pane in self.panes.values_mut() {
            pane.set_should_render(true);
            pane.set_should_render_boundaries(true);
            pane.render_full_viewport();
        }
        self.reset_boundaries();
    }
    pub fn has_active_panes(&self) -> bool {
        !self.active_panes.is_empty()
    }
    pub fn has_panes(&self) -> bool {
        !self.panes.is_empty()
    }
    pub fn render(
        &mut self,
        output: &mut Output,
        floating_panes_are_visible: bool,
        mouse_hover_pane_id: &HashMap<ClientId, PaneId>,
        current_pane_group: HashMap<ClientId, Vec<PaneId>>,
        client_id_override: Option<ClientId>,
        help_text_visible: &HashMap<ClientId, bool>,
        mouse_scroll_resize: bool,
        mouse_hover_tips: bool,
    ) -> Result<()> {
        let err_context = || "failed to render tiled panes";

        let mut connected_clients: HashSet<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };

        // If we have a client_id_override (for watcher rendering), add it temporarily
        if let Some(override_id) = client_id_override {
            connected_clients.insert(override_id);
        }

        let connected_clients: Vec<ClientId> = connected_clients.into_iter().collect();
        let multiple_users_exist_in_session = { self.connected_clients_in_app.borrow().len() > 1 };
        let mut client_id_to_boundaries: HashMap<ClientId, Boundaries> = HashMap::new();
        let fallback_line_style = self
            .style
            .border_style
            .uniform_style()
            .unwrap_or(LineStyle::Single);
        let under_floating = if floating_panes_are_visible {
            zellij_utils::structured_render::PANE_UNDER_FLOATING
        } else {
            0
        };
        let active_panes = if floating_panes_are_visible {
            HashMap::new()
        } else {
            self.active_panes
                .iter()
                .filter(|(client_id, _pane_id)| connected_clients.contains(client_id))
                .map(|(client_id, pane_id)| (*client_id, *pane_id))
                .collect()
        };
        let (stacked_pane_ids_under_flexible_pane, stacked_pane_ids_over_flexible_pane) = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .stacked_pane_ids_under_and_over_flexible_panes()
                .with_context(err_context)?
        };
        let (stacked_pane_ids_on_top_of_stacks, stacked_pane_ids_on_bottom_of_stacks) = {
            StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .stacked_pane_ids_on_top_and_bottom_of_stacks()
                .with_context(err_context)?
        };
        let multi_member_stack_ids = self.multi_member_stack_ids();
        let selectable_pane_count = self.panes.iter().filter(|(_, p)| p.selectable()).count();
        let content_pane_count = self
            .panes
            .iter()
            .filter(|(_, p)| p.selectable() && !p.borderless())
            .count();
        let omit_pane_title = self.pane_frame_style.draws_titles() && content_pane_count == 1;
        macro_rules! log_render_error {
            ($logged:expr, $failed:ident, $pane_id:expr, $err_context:expr, $result:expr) => {
                if let Err(e) = $result {
                    if !$logged.contains(&$pane_id) && !$failed.contains(&$pane_id) {
                        Err::<(), _>(e).with_context($err_context).non_fatal();
                    }
                    $failed.insert($pane_id);
                }
            };
        }
        let mut panes_that_failed_to_render: HashSet<PaneId> = HashSet::new();
        for (kind, pane) in self.panes.iter_mut() {
            match kind {
                PaneId::Terminal(_) => {
                    output.add_pane_contents(
                        &connected_clients,
                        pane.pid(),
                        pane.pane_contents(None, false, None),
                    );
                    if output.collect_ansi_pane_contents {
                        output.add_pane_contents_with_ansi(
                            &connected_clients,
                            pane.pid(),
                            pane.pane_contents_with_ansi(None, false, None),
                        );
                    }
                },
                PaneId::Plugin(_) => {
                    for client_id in &connected_clients {
                        output.add_pane_contents(
                            &[*client_id],
                            pane.pid(),
                            pane.pane_contents(Some(*client_id), false, None),
                        );
                        if output.collect_ansi_pane_contents {
                            output.add_pane_contents_with_ansi(
                                &[*client_id],
                                pane.pid(),
                                pane.pane_contents_with_ansi(Some(*client_id), false, None),
                            );
                        }
                    }
                },
            }

            if !self.panes_to_hide.contains(&pane.pid()) {
                let pane_is_stacked_under =
                    stacked_pane_ids_under_flexible_pane.contains(&pane.pid());
                let pane_is_stacked_over =
                    stacked_pane_ids_over_flexible_pane.contains(&pane.pid());
                let pane_is_on_top_of_stack =
                    stacked_pane_ids_on_top_of_stacks.contains(&pane.pid());
                let pane_is_on_bottom_of_stack =
                    stacked_pane_ids_on_bottom_of_stacks.contains(&pane.pid());
                let pane_is_no_ui_fullscreen = *self.fullscreen_covers_ui.borrow()
                    && self.fullscreen_is_active == Some(pane.pid());
                let should_draw_pane_frames =
                    self.pane_frame_style.draws_full_frames() && !pane_is_no_ui_fullscreen;
                let pane_is_stacked = pane
                    .current_geom()
                    .stacked
                    .is_some_and(|id| multi_member_stack_ids.contains(&id));
                let pane_is_one_liner_in_stack =
                    pane_is_stacked && pane.current_geom().rows.is_fixed();
                let pane_is_selectable = pane.selectable();
                for client_id in &connected_clients {
                    let focused = active_panes.get(client_id) == Some(&pane.pid());
                    output.add_pane_rect(
                        *client_id,
                        pane_rect_for_pane(pane, should_draw_pane_frames, focused, under_floating),
                        crate::output::PaneScroll::of(pane.pid(), pane.viewport_scroll_state()),
                    );
                }
                let show_help_text = active_panes.iter().any(|(client_id, pane_id)| {
                    pane_id == &pane.pid()
                        && help_text_visible.get(client_id).copied().unwrap_or(false)
                }) && selectable_pane_count > 1
                    && self.fullscreen_is_active.is_none();
                let reserved_rows_for_pane = if self.fullscreen_is_active.is_some() {
                    0
                } else {
                    { self.reserved_top_rows.borrow().get(&pane.pid()).copied() }.unwrap_or(0)
                };
                let visible_member_frame_override = if reserved_rows_for_pane > 0 {
                    let mut geom = pane.current_geom();
                    geom.y += reserved_rows_for_pane;
                    geom.rows.decrease_inner(reserved_rows_for_pane);
                    Some(geom)
                } else {
                    None
                };
                let pane_has_guest_modal = pane.has_guest_modal_for_any_client();
                let mut pane_contents_and_ui = PaneContentsAndUi::new(
                    pane,
                    output,
                    self.style,
                    &active_panes,
                    multiple_users_exist_in_session,
                    None,
                    pane_is_stacked_under,
                    pane_is_stacked_over,
                    should_draw_pane_frames,
                    &mouse_hover_pane_id,
                    current_pane_group.clone(),
                    show_help_text,
                    omit_pane_title && reserved_rows_for_pane == 0,
                    mouse_scroll_resize,
                    mouse_hover_tips,
                    self.dimmed_clients.clone(),
                    &self.client_display_slots.borrow(),
                );
                pane_contents_and_ui.set_frame_geom_override(visible_member_frame_override);
                pane_contents_and_ui.set_stacked_render_override(pane_is_stacked);
                if client_id_override.is_none() {
                    pane_contents_and_ui.set_live_views(self.live_views.clone());
                }
                pane_contents_and_ui.set_blank_title(reserved_rows_for_pane > 0);
                for client_id in &connected_clients {
                    let client_mode = self
                        .mode_info
                        .borrow()
                        .get(client_id)
                        .map(|mode_info| mode_info.mode)
                        .unwrap_or(self.default_mode);
                    let err_context =
                        || format!("failed to render tiled panes for client {client_id}");
                    if let PaneId::Plugin(..) = kind {
                        if !pane_is_one_liner_in_stack {
                            log_render_error!(
                                self.panes_with_logged_render_errors,
                                panes_that_failed_to_render,
                                *kind,
                                err_context,
                                pane_contents_and_ui.render_pane_contents_for_client(*client_id)
                            );
                        }
                    }
                    let is_floating = false;
                    if pane_is_no_ui_fullscreen {
                    } else if self.pane_frame_style.draws_full_frames() {
                        log_render_error!(
                            self.panes_with_logged_render_errors,
                            panes_that_failed_to_render,
                            *kind,
                            err_context,
                            pane_contents_and_ui.render_pane_frame(
                                *client_id,
                                client_mode,
                                self.session_is_mirrored,
                                is_floating,
                                pane_is_selectable,
                            )
                        );
                    } else if (self.pane_frame_style.draws_titles() || pane_is_stacked)
                        && reserved_rows_for_pane == 0
                    {
                        log_render_error!(
                            self.panes_with_logged_render_errors,
                            panes_that_failed_to_render,
                            *kind,
                            err_context,
                            pane_contents_and_ui.render_pane_frame(
                                *client_id,
                                client_mode,
                                self.session_is_mirrored,
                                is_floating,
                                pane_is_selectable,
                            )
                        );
                        let boundaries =
                            client_id_to_boundaries
                                .entry(*client_id)
                                .or_insert_with(|| {
                                    Boundaries::new(*self.viewport.borrow(), fallback_line_style)
                                });
                        pane_contents_and_ui.render_pane_boundaries(
                            *client_id,
                            client_mode,
                            boundaries,
                            self.session_is_mirrored,
                            pane_is_on_top_of_stack,
                            pane_is_on_bottom_of_stack,
                        );
                    } else {
                        let boundaries =
                            client_id_to_boundaries
                                .entry(*client_id)
                                .or_insert_with(|| {
                                    Boundaries::new(*self.viewport.borrow(), fallback_line_style)
                                });
                        pane_contents_and_ui.render_pane_boundaries(
                            *client_id,
                            client_mode,
                            boundaries,
                            self.session_is_mirrored,
                            pane_is_on_top_of_stack,
                            pane_is_on_bottom_of_stack,
                        );
                    }
                    pane_contents_and_ui.render_terminal_title_if_needed(
                        *client_id,
                        client_mode,
                        &mut self.window_title,
                    );
                }
                if let PaneId::Terminal(..) = kind {
                    if !pane_is_one_liner_in_stack {
                        if pane_has_guest_modal {
                            let (modal_clients, plain_clients): (Vec<ClientId>, Vec<ClientId>) =
                                connected_clients.iter().copied().partition(|client_id| {
                                    pane_contents_and_ui.client_has_guest_modal(*client_id)
                                });
                            if !plain_clients.is_empty() {
                                log_render_error!(
                                    self.panes_with_logged_render_errors,
                                    panes_that_failed_to_render,
                                    *kind,
                                    err_context,
                                    pane_contents_and_ui.render_pane_contents_to_multiple_clients(
                                        plain_clients.iter().copied(),
                                    )
                                );
                            } else {
                                pane_contents_and_ui.drain_pane_render_state();
                            }
                            for client_id in modal_clients {
                                log_render_error!(
                                    self.panes_with_logged_render_errors,
                                    panes_that_failed_to_render,
                                    *kind,
                                    err_context,
                                    pane_contents_and_ui.render_guest_modal_for_client(client_id)
                                );
                            }
                        } else {
                            log_render_error!(
                                self.panes_with_logged_render_errors,
                                panes_that_failed_to_render,
                                *kind,
                                err_context,
                                pane_contents_and_ui.render_pane_contents_to_multiple_clients(
                                    connected_clients.iter().copied(),
                                )
                            );
                        }
                    }
                }
                for client_id in &connected_clients {
                    log_render_error!(
                        self.panes_with_logged_render_errors,
                        panes_that_failed_to_render,
                        *kind,
                        err_context,
                        pane_contents_and_ui.render_fake_cursor_if_needed(*client_id)
                    );
                }
            }
        }
        self.panes_with_logged_render_errors = panes_that_failed_to_render;
        // render boundaries if needed
        for (client_id, boundaries) in client_id_to_boundaries {
            let mut boundaries_to_render = match boundaries
                .render(self.client_id_to_boundaries.get(&client_id))
                .with_context(err_context)
            {
                Ok(boundaries_to_render) => boundaries_to_render,
                Err(e) => {
                    Err::<(), _>(e).non_fatal();
                    continue;
                },
            };
            self.client_id_to_boundaries.insert(client_id, boundaries);
            if self.dimmed_clients.contains(&client_id) {
                crate::ui::pane_contents_and_ui::dim_character_chunks(&mut boundaries_to_render);
            }
            output
                .add_character_chunks_to_client(client_id, boundaries_to_render, None)
                .with_context(err_context)
                .non_fatal();
        }
        if floating_panes_are_visible {
            // we do this here so that when they are toggled off, we will make sure to re-render the title
            self.window_title = None;
        }
        Ok(())
    }
    pub fn get_panes(&self) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.panes.iter()
    }
    pub fn position_and_size_of_stack(&mut self, pane_id: &PaneId) -> Option<PaneGeom> {
        StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .position_and_size_of_stack(pane_id)
    }
    pub fn set_geom_for_pane_with_run(
        &mut self,
        run: Option<Run>,
        geom: PaneGeom,
        should_be_borderless: Option<bool>,
        border_style: Option<BorderStyleOverride>,
    ) {
        match self
            .panes
            .iter_mut()
            .find(|(_, p)| Run::fills_same_layout_slot(p.invoked_with(), &run))
        {
            Some((_, pane)) => {
                pane.set_geom(geom);
                if let Some(border_style) = border_style {
                    pane.set_border_style_override(border_style);
                }

                if let Some(should_be_borderless) = should_be_borderless {
                    pane.set_borderless(should_be_borderless);
                    if should_be_borderless {
                        pane.set_content_offset(Offset::default());
                    } else {
                        pane.set_content_offset(Offset::frame(1));
                    }
                } else if self.pane_frame_style.draws_full_frames() {
                    pane.set_content_offset(Offset::frame(1));
                }
            },
            None => {
                log::error!("Failed to find pane with run: {:?}", run);
            },
        }
    }
    pub fn set_geom_for_pane_with_id(&mut self, pane_id: &PaneId, geom: PaneGeom) {
        match self.panes.get_mut(pane_id) {
            Some(pane) => {
                pane.set_geom(geom);
            },
            None => {
                log::error!("Failed to find pane with id: {:?}", pane_id);
            },
        }
    }
    fn display_area_changed(&self, new_screen_size: Size) -> bool {
        let display_area = self.display_area.borrow();
        new_screen_size.rows != display_area.rows || new_screen_size.cols != display_area.cols
    }
    pub fn force_resize(&mut self) {
        let display_area = self.display_area.borrow().clone();
        self.resize(display_area);
    }

    pub fn resize(&mut self, new_screen_size: Size) {
        {
            if self.display_area_changed(new_screen_size) {
                self.clear_tombstones();
            }
            let mut display_area = self.display_area.borrow_mut();
            let mut viewport = self.viewport.borrow_mut();
            let Size { rows, cols } = new_screen_size;
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *display_area,
                *viewport,
            );

            let resize_horizontally = |pane_grid: &mut TiledPaneGrid,
                                       display_area: &mut Size,
                                       viewport: &mut Viewport,
                                       cols: usize|
             -> bool {
                match pane_grid.layout(SplitDirection::Horizontal, cols) {
                    Ok(_) => {
                        let column_difference = cols as isize - display_area.cols as isize;
                        viewport.cols = (viewport.cols as isize + column_difference) as usize;
                        display_area.cols = cols;
                        true
                    },
                    Err(e) => match e.downcast_ref::<ZellijError>() {
                        Some(ZellijError::PaneSizeUnchanged) => true,
                        _ => false,
                    },
                }
            };

            let resize_vertically = |pane_grid: &mut TiledPaneGrid,
                                     display_area: &mut Size,
                                     viewport: &mut Viewport,
                                     rows: usize|
             -> bool {
                match pane_grid.layout(SplitDirection::Vertical, rows) {
                    Ok(_) => {
                        let row_difference = rows as isize - display_area.rows as isize;
                        viewport.rows = (viewport.rows as isize + row_difference) as usize;
                        display_area.rows = rows;
                        true
                    },
                    Err(e) => match e.downcast_ref::<ZellijError>() {
                        Some(ZellijError::PaneSizeUnchanged) => true,
                        _ => false,
                    },
                }
            };

            let successfully_resized_horizontally =
                resize_horizontally(&mut pane_grid, &mut display_area, &mut viewport, cols);
            if successfully_resized_horizontally {
                resize_vertically(&mut pane_grid, &mut display_area, &mut viewport, rows);
            } else {
                log::warn!("Failed to resize horizontally, attempting to first resize vertically");
                let successfully_resized_vertically =
                    resize_vertically(&mut pane_grid, &mut display_area, &mut viewport, rows);
                if successfully_resized_vertically {
                    resize_horizontally(&mut pane_grid, &mut display_area, &mut viewport, cols);
                } else {
                    log::error!("Failed to resize vertically, will not attempt again.");
                }
            }
            display_area.rows = rows;
            display_area.cols = cols;
        }
        self.set_pane_frames(self.pane_frame_style);
    }

    pub fn resize_active_pane(
        &mut self,
        client_id: ClientId,
        strategy: &ResizeStrategy,
    ) -> Result<()> {
        if *self.stacked_resize.borrow() && strategy.direction.is_none() {
            if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
                self.stacked_resize_pane_with_id(active_pane_id, strategy, None)?;
                self.reapply_pane_frames();
            }
        } else {
            if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
                self.resize_pane_with_id(*strategy, active_pane_id, None)?;
            }
        }

        Ok(())
    }
    fn resize_or_stack_pane_up(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Up));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_up(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn resize_or_stack_pane_down(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Down));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_down(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn resize_or_stack_pane_left(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Left));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_left(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn resize_or_stack_pane_right(&mut self, pane_id: PaneId, resize_percent: (f64, f64)) -> bool {
        // true - successfully resized
        let mut strategy = ResizeStrategy::new(Resize::Increase, Some(Direction::Right));
        strategy.invert_on_boundaries = false;
        let successfully_resized_up =
            match self.resize_pane_with_id(strategy, pane_id, Some(resize_percent)) {
                Ok(_) => true,
                Err(_) => false,
            };
        if successfully_resized_up {
            return true;
        } else {
            let mut pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if let Some(pane_ids_to_resize) = pane_grid.stack_pane_right(&pane_id) {
                for pane_id in pane_ids_to_resize {
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let _ =
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
                    }
                }
                return true;
            }
        }
        false
    }
    fn update_tombstones_before_increase(
        &mut self,
        focused_pane_id: PaneId,
        pane_state: HashMap<PaneId, PaneGeom>,
    ) {
        match self.tombstones_before_increase.as_mut() {
            Some((focused_pane_id_in_tombstone, pane_geoms)) => {
                let last_state = pane_geoms.last();
                let last_state_has_same_pane_count = last_state
                    .map(|last_state| last_state.len() == pane_state.len())
                    .unwrap_or(false);
                let last_state_equals_current_state = last_state
                    .map(|last_state| last_state == &pane_state)
                    .unwrap_or(false);
                if last_state_equals_current_state {
                    return;
                }
                if *focused_pane_id_in_tombstone == focused_pane_id
                    && last_state_has_same_pane_count
                {
                    pane_geoms.push(pane_state);
                } else {
                    self.clear_tombstones();
                    self.tombstones_before_increase = Some((focused_pane_id, vec![pane_state]));
                }
            },
            None => {
                self.clear_tombstones();
                self.tombstones_before_increase = Some((focused_pane_id, vec![pane_state]));
            },
        }
    }
    fn update_tombstones_before_decrease(
        &mut self,
        focused_pane_id: PaneId,
        pane_state: HashMap<PaneId, PaneGeom>,
    ) {
        match self.tombstones_before_decrease.as_mut() {
            Some((focused_pane_id_in_tombstone, pane_geoms)) => {
                let last_state = pane_geoms.last();
                let last_state_has_same_pane_count = last_state
                    .map(|last_state| last_state.len() == pane_state.len())
                    .unwrap_or(false);
                let last_state_equals_current_state = last_state
                    .map(|last_state| last_state == &pane_state)
                    .unwrap_or(false);
                if last_state_equals_current_state {
                    return;
                }
                if *focused_pane_id_in_tombstone == focused_pane_id
                    && last_state_has_same_pane_count
                {
                    pane_geoms.push(pane_state);
                } else {
                    self.clear_tombstones();
                    self.tombstones_before_decrease = Some((focused_pane_id, vec![pane_state]));
                }
            },
            None => {
                self.clear_tombstones();
                self.tombstones_before_decrease = Some((focused_pane_id, vec![pane_state]));
            },
        }
    }
    fn clear_tombstones(&mut self) {
        self.tombstones_before_increase = None;
        self.tombstones_before_decrease = None;
    }
    pub fn stacked_resize_pane_with_id(
        &mut self,
        pane_id: PaneId,
        strategy: &ResizeStrategy,
        // override as rarely as possible to maintain ux consistency
        resize_percent_override: Option<(f64, f64)>,
    ) -> Result<bool> {
        let resize_percent = resize_percent_override.unwrap_or((30.0, 30.0));
        match strategy.resize {
            Resize::Increase => {
                match self.tombstones_before_decrease.as_mut() {
                    Some((tombstone_pane_id, tombstone_pane_state))
                        if *tombstone_pane_id == pane_id =>
                    {
                        if let Some(last_state) = tombstone_pane_state.pop() {
                            if last_state.len() == self.panes.len() {
                                for (pane_id, pane_geom) in last_state {
                                    self.panes
                                        .get_mut(&pane_id)
                                        .map(|pane| pane.set_geom(pane_geom));
                                }
                                self.reapply_pane_frames();
                                return Ok(true);
                            } else {
                                self.tombstones_before_decrease = None;
                            }
                        }
                    },
                    _ => {},
                }

                let mut current_pane_state = HashMap::new();
                for (pane_id, pane) in &self.panes {
                    current_pane_state.insert(*pane_id, pane.current_geom());
                }

                let (
                    direct_neighboring_pane_ids_above,
                    direct_neighboring_pane_ids_below,
                    direct_neighboring_pane_ids_to_the_left,
                    direct_neighboring_pane_ids_to_the_right,
                ) = {
                    let pane_grid = TiledPaneGrid::new(
                        &mut self.panes,
                        &self.panes_to_hide,
                        *self.display_area.borrow(),
                        *self.viewport.borrow(),
                    );
                    (
                        pane_grid.direct_neighboring_pane_ids_above(&pane_id),
                        pane_grid.direct_neighboring_pane_ids_below(&pane_id),
                        pane_grid.direct_neighboring_pane_ids_to_the_left(&pane_id),
                        pane_grid.direct_neighboring_pane_ids_to_the_right(&pane_id),
                    )
                };
                if !direct_neighboring_pane_ids_above.is_empty() {
                    if self.resize_or_stack_pane_up(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                if !direct_neighboring_pane_ids_below.is_empty() {
                    if self.resize_or_stack_pane_down(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                if !direct_neighboring_pane_ids_to_the_left.is_empty() {
                    if self.resize_or_stack_pane_left(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                if !direct_neighboring_pane_ids_to_the_right.is_empty() {
                    if self.resize_or_stack_pane_right(pane_id, resize_percent) {
                        self.update_tombstones_before_increase(pane_id, current_pane_state);
                        return Ok(true);
                    }
                }
                // normal resize if we can't do anything...
                match self.resize_pane_with_id(*strategy, pane_id, None) {
                    Ok(size_changed) => {
                        if size_changed {
                            self.update_tombstones_before_increase(pane_id, current_pane_state);
                        } else {
                            if self.fullscreen_is_active.is_none() {
                                self.toggle_pane_fullscreen(pane_id);
                                return Ok(self.fullscreen_is_active.is_some());
                            } else {
                                return Ok(false);
                            }
                        }
                        return Ok(size_changed);
                    },
                    Err(e) => Err(e),
                }
            },
            Resize::Decrease => {
                if self.fullscreen_is_active.is_some() {
                    self.unset_fullscreen();
                    return Ok(true);
                }

                match self.tombstones_before_increase.as_mut() {
                    Some((tombstone_pane_id, tombstone_pane_state))
                        if *tombstone_pane_id == pane_id =>
                    {
                        if let Some(last_state) = tombstone_pane_state.pop() {
                            if last_state.len() == self.panes.len() {
                                for (pane_id, pane_geom) in last_state {
                                    self.panes
                                        .get_mut(&pane_id)
                                        .map(|pane| pane.set_geom(pane_geom));
                                }
                                self.reapply_pane_frames();
                                return Ok(true);
                            } else {
                                self.tombstones_before_increase = None;
                            }
                        }
                    },
                    _ => {},
                }

                let mut current_pane_state = HashMap::new();
                for (pane_id, pane) in &self.panes {
                    current_pane_state.insert(*pane_id, pane.current_geom());
                }

                let mut pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                if let Some(pane_ids_to_resize) = pane_grid.unstack_pane_up(&pane_id) {
                    for pane_id in pane_ids_to_resize {
                        if let Some(pane) = self.panes.get_mut(&pane_id) {
                            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size)
                                .non_fatal();
                        }
                    }
                    self.reapply_pane_frames();
                    self.update_tombstones_before_decrease(pane_id, current_pane_state);
                    Ok(true)
                } else {
                    // normal resize if we were not inside a stack
                    // first try with our custom resize_percent
                    match self.resize_pane_with_id(*strategy, pane_id, Some(resize_percent)) {
                        Ok(pane_size_changed) => {
                            if pane_size_changed {
                                self.update_tombstones_before_decrease(pane_id, current_pane_state);
                                self.reapply_pane_frames();
                                Ok(pane_size_changed)
                            } else {
                                // if it doesn't work, try with the default resize percent
                                match self.resize_pane_with_id(*strategy, pane_id, None) {
                                    Ok(pane_size_changed) => {
                                        if pane_size_changed {
                                            self.update_tombstones_before_decrease(
                                                pane_id,
                                                current_pane_state,
                                            );
                                            self.reapply_pane_frames();
                                        }
                                        Ok(pane_size_changed)
                                    },
                                    Err(e) => Err(e),
                                }
                            }
                        },
                        Err(e) => Err(e),
                    }
                }
            },
        }
    }
    pub fn resize_pane_with_id(
        &mut self,
        strategy: ResizeStrategy,
        pane_id: PaneId,
        resize_percent: Option<(f64, f64)>,
    ) -> Result<bool> {
        let err_context = || format!("failed to resize pand with id: {:?}", pane_id);

        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );

        let mut pane_size_changed = false;
        match pane_grid
            .change_pane_size(
                &pane_id,
                &strategy,
                resize_percent.unwrap_or((RESIZE_PERCENT, RESIZE_PERCENT)),
            )
            .with_context(err_context)
        {
            Ok(changed) => {
                pane_size_changed = changed;
            },
            Err(err) => match err.downcast_ref::<ZellijError>() {
                Some(ZellijError::PaneSizeUnchanged) => {
                    // try once more with double the resize percent, but let's keep it at that
                    match pane_grid
                        .change_pane_size(
                            &pane_id,
                            &strategy,
                            (RESIZE_PERCENT * 2.0, RESIZE_PERCENT * 2.0),
                        )
                        .with_context(err_context)
                    {
                        Ok(_) => {},
                        Err(err) => match err.downcast_ref::<ZellijError>() {
                            Some(ZellijError::PaneSizeUnchanged) => Err::<(), _>(err).non_fatal(),
                            _ => {
                                return Err(err);
                            },
                        },
                    }
                },
                _ => {
                    return Err(err);
                },
            },
        }

        for pane in self.panes.values_mut() {
            // TODO: only for the panes whose width/height actually changed
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
        }
        self.reset_boundaries();
        Ok(pane_size_changed)
    }

    pub fn pane_edge_can_move(&mut self, pane_id: PaneId, direction: Direction) -> bool {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.edge_can_move(&pane_id, direction)
    }

    pub fn resize_pane_with_strategies(
        &mut self,
        pane_id: PaneId,
        strategies: &[ResizeStrategy],
        change_by: (f64, f64),
    ) -> Result<()> {
        let err_context = || format!("failed to resize pane {:?} with strategies", pane_id);

        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );

        for strategy in strategies {
            let _ = pane_grid
                .change_pane_size(&pane_id, strategy, change_by)
                .with_context(err_context);
        }

        for pane in self.panes.values_mut() {
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
        }
        self.reset_boundaries();
        Ok(())
    }

    pub fn focus_next_pane(&mut self, client_id: ClientId) {
        let Some(active_pane_id) = self.get_active_pane_id(client_id) else {
            return;
        };
        let next_active_pane_id = {
            let pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            pane_grid.next_selectable_pane_id(&active_pane_id)
        };
        let Some(next_active_pane_id) = next_active_pane_id else {
            return;
        };
        if self
            .panes
            .get(&next_active_pane_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&next_active_pane_id);
            self.reapply_pane_frames();
        }

        if active_pane_id != next_active_pane_id {
            self.active_panes.set_last_pane(client_id, active_pane_id);
        }
        self.active_panes
            .insert(client_id, next_active_pane_id, &mut self.panes);
        self.set_pane_active_at(next_active_pane_id);
        self.reset_boundaries();
    }
    pub fn focus_previous_pane(&mut self, client_id: ClientId) {
        let Some(active_pane_id) = self.get_active_pane_id(client_id) else {
            return;
        };
        let next_active_pane_id = {
            let pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            pane_grid.previous_selectable_pane_id(&active_pane_id)
        };
        let Some(next_active_pane_id) = next_active_pane_id else {
            return;
        };

        if self
            .panes
            .get(&next_active_pane_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&next_active_pane_id);
            self.reapply_pane_frames();
        }
        if active_pane_id != next_active_pane_id {
            self.active_panes.set_last_pane(client_id, active_pane_id);
        }
        self.active_panes
            .insert(client_id, next_active_pane_id, &mut self.panes);
        self.set_pane_active_at(next_active_pane_id);
        self.reset_boundaries();
    }
    pub fn focus_last_pane(&mut self, client_id: ClientId) {
        let Some(last_pane_id) = self.get_last_pane_id(client_id) else {
            self.focus_previous_pane(client_id);
            return;
        };

        let Some(previously_active_pane_id) = self.active_panes.get(&client_id).copied() else {
            return;
        };
        if !self.panes.contains_key(&last_pane_id) || last_pane_id == previously_active_pane_id {
            self.focus_previous_pane(client_id);
            return;
        }

        if let Some(previously_active_pane) = self.panes.get_mut(&previously_active_pane_id) {
            previously_active_pane.set_should_render(true);
            previously_active_pane.render_full_viewport();
        }

        let Some(next_active_pane) = self.panes.get_mut(&last_pane_id) else {
            return;
        };
        let stacked = next_active_pane.current_geom().stacked;
        next_active_pane.set_should_render(true);
        // we render the full viewport to remove any ui elements that might have been
        // there before (eg. another user's cursor)
        next_active_pane.render_full_viewport();

        self.focus_pane(last_pane_id, client_id);
        self.set_pane_active_at(last_pane_id);
        if let Some(stack_id) = stacked {
            // we do this because a stack pane focus change also changes its
            // geometry and we need to let the pty know about this (like in a
            // normal size change)
            self.focus_pane_for_all_clients_in_stack(last_pane_id, stack_id);
            self.reapply_pane_frames();
        }
    }
    fn set_pane_active_at(&mut self, pane_id: PaneId) {
        if let Some(pane) = self.get_pane_mut(pane_id) {
            pane.set_active_at(Instant::now());
        }
    }
    pub fn cursor_height_width_ratio(&self) -> Option<usize> {
        let character_cell_size = self.character_cell_size.borrow();
        character_cell_size.map(|size_in_pixels| {
            (size_in_pixels.height as f64 / size_in_pixels.width as f64).round() as usize
        })
    }
    pub fn focus_pane_on_edge(&mut self, direction: Direction, client_id: ClientId) {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let Some(next_index) = pane_grid.pane_id_on_edge(direction) else {
            return;
        };
        if let Some(previously_active_pane) = self
            .active_panes
            .get(&client_id)
            .copied()
            .and_then(|active_pane_id| self.panes.get_mut(&active_pane_id))
        {
            previously_active_pane.set_should_render(true);
            previously_active_pane.render_full_viewport();
        }
        if let Some(next_active_pane) = self.panes.get_mut(&next_index) {
            next_active_pane.set_should_render(true);
            next_active_pane.render_full_viewport();
        }

        self.focus_pane(next_index, client_id);
        self.set_pane_active_at(next_index);
    }
    pub fn focus_pane_adjacent_to(
        &mut self,
        pane_id: PaneId,
        direction: Direction,
        client_id: ClientId,
    ) -> Option<PaneId> {
        if !self.panes.contains_key(&pane_id) {
            return None;
        }
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = match direction {
            Direction::Left => pane_grid.next_selectable_pane_id_to_the_left(&pane_id),
            Direction::Down => pane_grid.next_selectable_pane_id_below(&pane_id, false),
            Direction::Up => pane_grid.next_selectable_pane_id_above(&pane_id, false),
            Direction::Right => pane_grid.next_selectable_pane_id_to_the_right(&pane_id),
        }?;
        if let Some(previously_active_pane) = self
            .active_panes
            .get(&client_id)
            .copied()
            .and_then(|active_pane_id| self.panes.get_mut(&active_pane_id))
        {
            previously_active_pane.set_should_render(true);
            previously_active_pane.render_full_viewport();
        }
        if let Some(next_active_pane) = self.panes.get_mut(&next_index) {
            next_active_pane.set_should_render(true);
            next_active_pane.render_full_viewport();
        }
        self.focus_pane(next_index, client_id);
        self.set_pane_active_at(next_index);
        Some(next_index)
    }
    pub fn move_focus_left(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid.next_selectable_pane_id_to_the_left(&active_pane_id);
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn move_focus_down(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let mut pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid
                    .next_selectable_pane_id_below(&active_pane_id, false)
                    .or_else(|| pane_grid.progress_stack_down_if_in_stack(&active_pane_id));
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        let mut next_active_pane_stack_id = None;
                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane_stack_id = next_active_pane.current_geom().stacked;
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);
                        if let Some(stack_id) = next_active_pane_stack_id {
                            // we do this because a stack pane focus change also changes its
                            // geometry and we need to let the pty know about this (like in a
                            // normal size change)
                            self.focus_pane_for_all_clients_in_stack(p, stack_id);
                            self.reapply_pane_frames();
                        }

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn move_focus_up(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let mut pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid
                    .next_selectable_pane_id_above(&active_pane_id, false)
                    .or_else(|| pane_grid.progress_stack_up_if_in_stack(&active_pane_id));
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        let mut next_active_pane_stack_id = None;
                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane_stack_id = next_active_pane.current_geom().stacked;
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);
                        if let Some(stack_id) = next_active_pane_stack_id {
                            // we do this because a stack pane focus change also changes its
                            // geometry and we need to let the pty know about this (like in a
                            // normal size change)
                            self.focus_pane_for_all_clients_in_stack(p, stack_id);
                            self.reapply_pane_frames();
                        }

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn move_focus_right(&mut self, client_id: ClientId) -> bool {
        match self.get_active_pane_id(client_id) {
            Some(active_pane_id) => {
                let pane_grid = TiledPaneGrid::new(
                    &mut self.panes,
                    &self.panes_to_hide,
                    *self.display_area.borrow(),
                    *self.viewport.borrow(),
                );
                let next_index = pane_grid.next_selectable_pane_id_to_the_right(&active_pane_id);
                match next_index {
                    Some(p) => {
                        if let Some(previously_active_pane) = self.panes.get_mut(&active_pane_id) {
                            previously_active_pane.set_should_render(true);
                            previously_active_pane.render_full_viewport();
                        }

                        if let Some(next_active_pane) = self.panes.get_mut(&p) {
                            next_active_pane.set_should_render(true);
                            next_active_pane.render_full_viewport();
                        }

                        self.focus_pane(p, client_id);
                        self.set_pane_active_at(p);

                        true
                    },
                    None => false,
                }
            },
            None => false,
        }
    }
    pub fn switch_active_pane_with(&mut self, pane_id: PaneId) {
        if let Some(active_pane_id) = self.first_active_pane_id() {
            if let PaneId::Plugin(_) = active_pane_id {
                // we do not implicitly change the location of plugin panes
                // TODO: we might want to make this configurable through a layout property or a
                // plugin API
                return;
            }
            let Some(current_position) = self.panes.get(&active_pane_id) else {
                return;
            };
            let prev_geom = current_position.position_and_size();
            let prev_geom_override = current_position.geom_override();

            let Some(new_position) = self.panes.get_mut(&pane_id) else {
                return;
            };
            let next_geom = new_position.position_and_size();
            let next_geom_override = new_position.geom_override();
            new_position.set_geom(prev_geom);
            if let Some(geom) = prev_geom_override {
                new_position.set_geom_override(geom);
            }
            resize_pty!(
                new_position,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .non_fatal();
            new_position.set_should_render(true);

            if let Some(current_position) = self.panes.get_mut(&active_pane_id) {
                current_position.set_geom(next_geom);
                if let Some(geom) = next_geom_override {
                    current_position.set_geom_override(geom);
                }
                resize_pty!(
                    current_position,
                    self.os_api,
                    self.senders,
                    self.character_cell_size
                )
                .non_fatal();
                current_position.set_should_render(true);
            }
            self.focus_pane_for_all_clients(active_pane_id);
            self.set_pane_frames(self.pane_frame_style);
        }
    }
    pub fn move_active_pane(&mut self, search_backwards: bool, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane(search_backwards, active_pane_id)
        }
    }
    pub fn move_pane(&mut self, search_backwards: bool, pane_id: PaneId) {
        let new_position_id = {
            let pane_grid = TiledPaneGrid::new(
                &mut self.panes,
                &self.panes_to_hide,
                *self.display_area.borrow(),
                *self.viewport.borrow(),
            );
            if search_backwards {
                pane_grid.previous_selectable_pane_id(&pane_id)
            } else {
                pane_grid.next_selectable_pane_id(&pane_id)
            }
        };
        let Some(new_position_id) = new_position_id else {
            return;
        };
        if !self.panes.contains_key(&new_position_id) {
            return;
        }
        if self
            .panes
            .get(&new_position_id)
            .map(|p| p.current_geom().is_stacked())
            .unwrap_or(false)
        {
            let _ = StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
                .expand_pane(&new_position_id);
            self.reapply_pane_frames();
        }

        self.swap_pane_positions(pane_id, new_position_id);
    }
    fn swap_pane_positions(&mut self, pane_id: PaneId, other_pane_id: PaneId) {
        let Some((prev_geom, prev_geom_override)) = self
            .panes
            .get(&pane_id)
            .map(|p| (p.position_and_size(), p.geom_override()))
        else {
            log::error!("Cannot move pane {:?}: pane not found", pane_id);
            return;
        };
        let Some((next_geom, next_geom_override)) = self
            .panes
            .get(&other_pane_id)
            .map(|p| (p.position_and_size(), p.geom_override()))
        else {
            log::error!("Cannot move pane {:?}: pane not found", other_pane_id);
            return;
        };
        if let Some(new_position) = self.panes.get_mut(&other_pane_id) {
            new_position.set_geom(prev_geom);
            if let Some(geom) = prev_geom_override {
                new_position.set_geom_override(geom);
            }
            resize_pty!(
                new_position,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .non_fatal();
            new_position.set_should_render(true);
        }
        if let Some(current_position) = self.panes.get_mut(&pane_id) {
            current_position.set_geom(next_geom);
            if let Some(geom) = next_geom_override {
                current_position.set_geom_override(geom);
            }
            resize_pty!(
                current_position,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .non_fatal();
            current_position.set_should_render(true);
        }
        self.reapply_pane_focus();
        self.set_pane_frames(self.pane_frame_style);
    }
    pub fn move_active_pane_down(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_down(active_pane_id);
        }
    }
    pub fn move_pane_down(&mut self, pane_id: PaneId) {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid
            .next_selectable_pane_id_below(&pane_id, false)
            .or_else(|| pane_grid.progress_stack_down_if_in_stack(&pane_id));
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_active_pane_left(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_left(active_pane_id);
        }
    }
    pub fn move_pane_left(&mut self, pane_id: PaneId) {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid.next_selectable_pane_id_to_the_left(&pane_id);
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_active_pane_right(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_right(active_pane_id);
        }
    }
    pub fn move_pane_right(&mut self, pane_id: PaneId) {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid.next_selectable_pane_id_to_the_right(&pane_id);
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_active_pane_up(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.move_pane_up(active_pane_id);
        }
    }
    pub fn move_pane_up(&mut self, pane_id: PaneId) {
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let next_index = pane_grid
            .next_selectable_pane_id_above(&pane_id, false)
            .or_else(|| pane_grid.progress_stack_up_if_in_stack(&pane_id));
        if let Some(p) = next_index {
            self.swap_pane_positions(pane_id, p);
        }
    }
    pub fn move_clients_out_of_pane(&mut self, pane_id: PaneId) {
        let active_panes: Vec<(ClientId, PaneId)> = self
            .active_panes
            .iter()
            .map(|(cid, pid)| (*cid, *pid))
            .collect();
        let clients_need_to_be_moved = active_panes.iter().any(|(_c_id, p_id)| *p_id == pane_id);
        if !clients_need_to_be_moved {
            return;
        }

        // find the most recently active pane
        let mut next_active_pane_candidates: Vec<(&PaneId, &Box<dyn Pane>)> = self
            .panes
            .iter()
            .filter(|(p_id, p)| !self.panes_to_hide.contains(p_id) && p.selectable())
            .collect();
        next_active_pane_candidates.sort_by(|(_pane_id_a, pane_a), (_pane_id_b, pane_b)| {
            pane_a.active_at().cmp(&pane_b.active_at())
        });
        let next_active_pane_id = next_active_pane_candidates
            .last()
            .map(|(pane_id, _pane)| **pane_id);
        let last_active_pane_id = next_active_pane_candidates
            .iter()
            .rev()
            .nth(1)
            .map(|(pane_id, _pane)| **pane_id);

        match next_active_pane_id {
            Some(next_active_pane_id) => {
                if self
                    .panes
                    .get(&next_active_pane_id)
                    .map(|p| p.current_geom().is_stacked())
                    .unwrap_or(false)
                {
                    self.expand_pane_in_stack(next_active_pane_id);
                }
                for (client_id, active_pane_id) in active_panes {
                    if active_pane_id == pane_id {
                        self.active_panes
                            .insert(client_id, next_active_pane_id, &mut self.panes);
                        if let Some(last_active_pane_id) = last_active_pane_id {
                            self.active_panes
                                .set_last_pane(client_id, last_active_pane_id);
                        }
                    }
                }
            },
            None => self.active_panes.clear(&mut self.panes),
        }
    }
    pub fn extract_pane(&mut self, pane_id: PaneId) -> Option<Box<dyn Pane>> {
        self.reset_boundaries();
        self.panes_to_hide.forget(&pane_id);
        self.places_beside_covered_panes.remove(&pane_id);
        self.panes.remove(&pane_id)
    }
    pub fn remove_pane(&mut self, pane_id: PaneId) -> Option<Box<dyn Pane>> {
        let closed_logical_position = self
            .panes
            .get(&pane_id)
            .and_then(|pane| pane.position_and_size().logical_position);
        let neighbors_already_hold_its_space =
            self.panes_to_hide.is_covered(&pane_id) && self.fullscreen_is_active != Some(pane_id);
        if neighbors_already_hold_its_space {
            self.hand_collapsed_pane_constraints_to_neighbors(pane_id);
        }
        self.panes_to_hide.forget(&pane_id);
        self.places_beside_covered_panes.remove(&pane_id);
        let mut pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let closed_pane = if neighbors_already_hold_its_space {
            let closed_pane = self.panes.remove(&pane_id);
            self.move_clients_out_of_pane(pane_id);
            self.set_pane_frames(self.pane_frame_style);
            closed_pane
        } else if pane_grid.fill_space_over_pane(pane_id) {
            // successfully filled space over pane
            let closed_pane = self.panes.remove(&pane_id);
            self.move_clients_out_of_pane(pane_id);
            self.set_pane_frames(self.pane_frame_style);
            closed_pane
        } else {
            let closed_pane = self.panes.remove(&pane_id);
            if closed_pane
                .as_ref()
                .map(|p| p.selectable())
                .unwrap_or(false)
            {
                // this is a bit of a roundabout way to say: this is the last pane and so the tab
                // should be destroyed
                self.active_panes.clear(&mut self.panes);
            }
            closed_pane
        };
        if let Some(closed_logical_position) = closed_logical_position {
            for pane in self.panes.values_mut() {
                let mut geom = pane.position_and_size();
                if geom
                    .logical_position
                    .is_some_and(|position| position > closed_logical_position)
                {
                    geom.logical_position = geom.logical_position.map(|position| position - 1);
                    pane.set_geom(geom);
                }
            }
        }
        closed_pane
    }
    pub fn hold_pane(
        &mut self,
        pane_id: PaneId,
        exit_status: Option<i32>,
        is_first_run: bool,
        run_command: RunCommand,
    ) {
        self.panes
            .get_mut(&pane_id)
            .map(|p| p.hold(exit_status, is_first_run, run_command));
    }
    pub fn panes_to_hide_contains(&self, pane_id: PaneId) -> bool {
        self.panes_to_hide.contains(&pane_id)
    }
    pub fn fullscreen_is_active(&self) -> bool {
        self.fullscreen_is_active.is_some()
    }
    pub fn fullscreen_pane_id(&self) -> Option<PaneId> {
        self.fullscreen_is_active
    }
    pub fn fullscreen_covers_ui(&self) -> bool {
        *self.fullscreen_covers_ui.borrow()
    }
    pub fn unset_fullscreen(&mut self) {
        if let Some(fullscreen_pane_id) = self.fullscreen_is_active {
            for pane_id in self.panes_to_hide.unset_fullscreen() {
                if let Some(pane) = self.get_pane_mut(pane_id) {
                    pane.set_should_render(true);
                    pane.set_should_render_boundaries(true);
                }
            }
            let viewport = *self.viewport.borrow();
            for pane in self.panes.values_mut() {
                if !is_inside_viewport(&viewport, pane) {
                    pane.reset_size_and_position_override();
                }
            }
            if let Some(fullscreen_pane) = self.get_pane_mut(fullscreen_pane_id) {
                fullscreen_pane.reset_size_and_position_override();
            }
            *self.fullscreen_covers_ui.borrow_mut() = false;
            self.rerun_layout_solver_and_rerender();
            self.fullscreen_is_active = None;
        }
    }
    pub fn toggle_active_pane_fullscreen(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.toggle_pane_fullscreen(active_pane_id);
        }
    }

    pub fn toggle_active_pane_no_ui_fullscreen(&mut self, client_id: ClientId) {
        if let Some(active_pane_id) = self.get_active_pane_id(client_id) {
            self.toggle_pane_no_ui_fullscreen(active_pane_id);
        }
    }

    pub fn toggle_pane_fullscreen(&mut self, pane_id: PaneId) {
        if self.fullscreen_is_active.is_some() {
            let was_no_ui = *self.fullscreen_covers_ui.borrow();
            self.unset_fullscreen();
            if was_no_ui {
                self.set_fullscreen(pane_id, false);
            }
        } else {
            self.set_fullscreen(pane_id, false);
        }
    }

    pub fn toggle_pane_no_ui_fullscreen(&mut self, pane_id: PaneId) {
        if self.fullscreen_is_active.is_some() {
            let was_no_ui = *self.fullscreen_covers_ui.borrow();
            self.unset_fullscreen();
            if !was_no_ui {
                self.set_fullscreen(pane_id, true);
            }
        } else {
            self.set_fullscreen(pane_id, true);
        }
    }

    fn set_fullscreen(&mut self, pane_id: PaneId, covers_ui: bool) {
        let covered = self.panes_covered_by_fullscreen(pane_id, covers_ui);
        if covered.is_empty() && !covers_ui {
            return;
        }
        self.panes_to_hide.set_fullscreen(pane_id, covered);
        if covers_ui {
            self.expand_pane_over_whole_display(pane_id);
        } else {
            self.pin_panes_outside_viewport_in_place();
            self.expand_pane_over_whole_viewport(pane_id);
        }
        self.focus_pane_for_all_clients(pane_id);
        self.fullscreen_is_active = Some(pane_id);
        *self.fullscreen_covers_ui.borrow_mut() = covers_ui;
        self.rerun_layout_solver_and_rerender();
    }

    fn panes_covered_by_fullscreen(
        &self,
        fullscreen_pane_id: PaneId,
        covers_ui: bool,
    ) -> HashSet<PaneId> {
        let viewport = *self.viewport.borrow();
        self.panes
            .iter()
            .filter(|(id, pane)| {
                **id != fullscreen_pane_id && (covers_ui || is_inside_viewport(&viewport, pane))
            })
            .map(|(id, _)| *id)
            .collect()
    }

    fn pin_panes_outside_viewport_in_place(&mut self) {
        let viewport = *self.viewport.borrow();
        for pane in self.panes.values_mut() {
            if !is_inside_viewport(&viewport, pane) {
                pane.set_geom_override(pane.position_and_size());
            }
        }
    }

    fn expand_pane_over_whole_display(&mut self, pane_id: PaneId) {
        let display_area = { *self.display_area.borrow() };
        self.expand_pane_over_area(pane_id, 0, 0, display_area.rows, display_area.cols);
    }

    fn expand_pane_over_whole_viewport(&mut self, pane_id: PaneId) {
        let viewport = { *self.viewport.borrow() };
        self.expand_pane_over_area(
            pane_id,
            viewport.x,
            viewport.y,
            viewport.rows,
            viewport.cols,
        );
    }

    fn expand_pane_over_area(
        &mut self,
        pane_id: PaneId,
        x: usize,
        y: usize,
        rows: usize,
        cols: usize,
    ) {
        if let Some(pane) = self.get_pane_mut(pane_id) {
            let mut expanded_geom = PaneGeom {
                x,
                y,
                ..Default::default()
            };
            expanded_geom.rows.set_inner(rows);
            expanded_geom.cols.set_inner(cols);
            pane.set_geom_override(expanded_geom);
        }
    }

    fn rerun_layout_solver_and_rerender(&mut self) {
        self.set_force_render();
        let display_area = *self.display_area.borrow();
        self.resize(display_area);
    }

    pub(crate) fn reenter_active_pane_fullscreen(&mut self, client_id: ClientId, covers_ui: bool) {
        if covers_ui {
            self.toggle_active_pane_no_ui_fullscreen(client_id);
        } else {
            self.toggle_active_pane_fullscreen(client_id);
        }
    }

    pub fn focus_pane_left_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_left(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn focus_pane_right_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_right(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn focus_pane_up_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_up(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn focus_pane_down_fullscreen(&mut self, client_id: ClientId) -> bool {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        let ret = self.move_focus_down(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
        return ret;
    }

    pub fn switch_next_pane_fullscreen(&mut self, client_id: ClientId) {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        self.focus_next_pane(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
    }

    pub fn switch_prev_pane_fullscreen(&mut self, client_id: ClientId) {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        self.focus_previous_pane(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
    }

    pub fn switch_last_pane_fullscreen(&mut self, client_id: ClientId) {
        let covers_ui = *self.fullscreen_covers_ui.borrow();
        self.unset_fullscreen();
        self.focus_last_pane(client_id);
        self.reenter_active_pane_fullscreen(client_id, covers_ui);
    }

    pub fn panes_to_hide_count(&self) -> usize {
        self.panes_to_hide.len()
    }
    pub fn visible_panes_count(&self) -> usize {
        self.panes.len().saturating_sub(self.panes_to_hide.len())
    }
    /// Take a pane out of the layout's space, or put it back, and say whether that changed
    /// anything.
    ///
    /// A collapsed pane drops out of the constraint solve, so its neighbors grow over the
    /// space it held. It keeps its size constraint the whole time, so expanding gives back
    /// exactly the row or column the layout asked for rather than an approximation of it.
    ///
    /// The caller relays out the tab afterwards, which is also where the pane's geometry is
    /// kept current: see `take_collapsed_panes`.
    pub fn set_pane_collapsed(&mut self, pane_id: PaneId, collapsed: bool) -> bool {
        if !collapsed {
            return self.panes_to_hide.unset_covered(&pane_id);
        }
        if !self.panes_to_hide.set_covered(pane_id) {
            return false;
        }
        let another_pane_can_take_focus = self.panes.iter().any(|(id, pane)| {
            *id != pane_id && pane.selectable() && !self.panes_to_hide.contains(id)
        });
        if another_pane_can_take_focus {
            self.move_clients_out_of_pane(pane_id);
        }
        true
    }
    pub fn serialization_geoms_with_collapsed_panes_expanded(&self) -> HashMap<PaneId, PaneGeom> {
        let collapsed_spaces: Vec<PaneGeom> = self
            .panes_to_hide
            .covered()
            .filter_map(|pane_id| self.panes.get(pane_id))
            .map(|pane| pane.position_and_size())
            .collect();
        self.geoms_with_spaces_given_back(&collapsed_spaces)
    }
    fn geoms_with_spaces_given_back(
        &self,
        collapsed_spaces: &[PaneGeom],
    ) -> HashMap<PaneId, PaneGeom> {
        let mut geoms: HashMap<PaneId, PaneGeom> = HashMap::new();
        if collapsed_spaces.is_empty() {
            return geoms;
        }
        let mut stacks: BTreeMap<usize, Vec<(PaneId, PaneGeom)>> = BTreeMap::new();
        let mut standalone_panes = vec![];
        for (pane_id, pane) in &self.panes {
            if self.panes_to_hide.is_covered(pane_id) {
                continue;
            }
            let geom = pane.position_and_size();
            match geom.stacked {
                Some(stack_id) => stacks
                    .entry(stack_id)
                    .or_insert_with(Vec::new)
                    .push((*pane_id, geom)),
                None => standalone_panes.push((*pane_id, geom)),
            }
        }
        // a stack takes part as the one pane it is in the layout
        let stacks: Vec<(Vec<(PaneId, PaneGeom)>, PaneGeom)> = stacks
            .into_values()
            .filter_map(|mut members| {
                members.sort_by_key(|(_, geom)| geom.y);
                let stack_geom = bounding_geom_of_stack(&members)?;
                Some((members, stack_geom))
            })
            .collect();
        let mut expanded: Vec<PaneGeom> = standalone_panes
            .iter()
            .map(|(_, geom)| *geom)
            .chain(stacks.iter().map(|(_, stack_geom)| *stack_geom))
            .collect();
        let place_of = |pane_id: &PaneId| self.places_beside_covered_panes.get(pane_id).copied();
        let places: Vec<Option<PaneGeom>> = standalone_panes
            .iter()
            .map(|(pane_id, _)| place_of(pane_id))
            .chain(stacks.iter().map(|(members, _)| {
                let places: Option<Vec<(PaneId, PaneGeom)>> = members
                    .iter()
                    .map(|(pane_id, _)| Some((*pane_id, place_of(pane_id)?)))
                    .collect();
                bounding_geom_of_stack(&places?)
            }))
            .collect();
        for space in collapsed_spaces {
            take_neighbors_off_collapsed_space(&mut expanded, &places, space);
        }
        let (expanded_panes, expanded_stacks) = expanded.split_at(standalone_panes.len());
        for ((pane_id, geom), expanded) in standalone_panes.iter().zip(expanded_panes) {
            if expanded != geom {
                geoms.insert(*pane_id, *expanded);
            }
        }
        for ((members, stack_geom), expanded) in stacks.iter().zip(expanded_stacks) {
            if expanded == stack_geom {
                continue;
            }
            for (pane_id, geom) in fit_stack_members_into(members, *expanded) {
                geoms.insert(pane_id, geom);
            }
        }
        geoms
    }
    fn hand_collapsed_pane_constraints_to_neighbors(&mut self, pane_id: PaneId) {
        let Some(space) = self
            .panes
            .get(&pane_id)
            .map(|pane| pane.position_and_size())
        else {
            return;
        };
        let expanded_geoms = self.geoms_with_spaces_given_back(&[space]);
        let mut row_gains = vec![];
        let mut col_gains = vec![];
        for (neighbor_id, expanded) in &expanded_geoms {
            let Some(current) = self.panes.get(neighbor_id).map(|p| p.position_and_size()) else {
                continue;
            };
            let row_gain = current
                .rows
                .as_usize()
                .saturating_sub(expanded.rows.as_usize());
            let col_gain = current
                .cols
                .as_usize()
                .saturating_sub(expanded.cols.as_usize());
            if row_gain > 0 && current.rows.is_percent() {
                row_gains.push((*neighbor_id, row_gain));
            }
            if col_gain > 0 && current.cols.is_percent() {
                col_gains.push((*neighbor_id, col_gain));
            }
        }
        let distribute = |gains: &[(PaneId, usize)], freed_percent: Option<f64>| {
            let total_gain: usize = gains.iter().map(|(_, gain)| gain).sum();
            freed_percent
                .filter(|_| total_gain > 0)
                .map(|freed_percent| {
                    gains
                        .iter()
                        .map(|(id, gain)| (*id, freed_percent * *gain as f64 / total_gain as f64))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        for (neighbor_id, share) in distribute(&row_gains, space.rows.as_percent()) {
            if let Some(neighbor) = self.panes.get_mut(&neighbor_id) {
                let mut geom = neighbor.position_and_size();
                if let Some(percent) = geom.rows.as_percent() {
                    geom.rows.set_percent(percent + share);
                    neighbor.set_geom(geom);
                }
            }
        }
        for (neighbor_id, share) in distribute(&col_gains, space.cols.as_percent()) {
            if let Some(neighbor) = self.panes.get_mut(&neighbor_id) {
                let mut geom = neighbor.position_and_size();
                if let Some(percent) = geom.cols.as_percent() {
                    geom.cols.set_percent(percent + share);
                    neighbor.set_geom(geom);
                }
            }
        }
    }
    pub fn pane_is_collapsed(&self, pane_id: &PaneId) -> bool {
        self.panes_to_hide.is_covered(pane_id)
    }
    /// Let the collapsed panes take part in the next solve, and hand them back so the caller
    /// can collapse them again over the result.
    ///
    /// Being filtered out of the solve is what stops a collapsed pane from holding space, but
    /// it also means nothing writes geometry to it, so across a resize or a relayout it would
    /// be left describing a display area that no longer exists. That is worse than merely
    /// stale: the solver reconstructs the layout tree from where the panes currently sit, so
    /// one pane in the wrong place gives the next solve a tree that does not match the screen.
    /// Solving with them and then collapsing again over the answer keeps their geometry
    /// current for the moment they are expanded.
    ///
    /// Paired with `restore_collapsed_panes`. Nesting is safe: the inner call finds nothing
    /// left to take and restores nothing.
    pub fn take_collapsed_panes(&mut self) -> CoveredPanes {
        self.panes_to_hide.take_covered()
    }
    /// Put back what `take_collapsed_panes` took, and say whether there was anything to put
    /// back. The caller solves again when there was, so the neighbors reclaim the space.
    ///
    /// A pane that closed while the set was taken out was never forgotten by `panes_to_hide`,
    /// so anything that is no longer here is dropped on the way in.
    pub fn restore_collapsed_panes(&mut self, mut collapsed: CoveredPanes) -> bool {
        let panes = &self.panes;
        collapsed.retain(|pane_id| panes.contains_key(pane_id));
        if collapsed.is_empty() {
            return false;
        }
        self.panes_to_hide.restore_covered(collapsed);
        // the layout was just solved with them, unless the caller did not get that far: a pane
        // that is on top of one of them was not placed by that solve
        let covered_spaces: Vec<PaneGeom> = self
            .panes_to_hide
            .covered()
            .filter_map(|pane_id| self.panes.get(pane_id))
            .map(|pane| pane.position_and_size())
            .collect();
        for (pane_id, pane) in &self.panes {
            let place = pane.position_and_size();
            if !covered_spaces
                .iter()
                .any(|space| geoms_overlap(&place, space))
            {
                self.places_beside_covered_panes.insert(*pane_id, place);
            }
        }
        true
    }
    pub fn set_bar_hidden(&mut self, pane_id: PaneId, hidden: bool) -> bool {
        if !self.panes.contains_key(&pane_id) {
            return false;
        }
        if !hidden {
            let holds_no_space_of_its_own = self.panes_to_hide.is_hidden_bar(&pane_id)
                && !self.panes_to_hide.is_collapsed(&pane_id);
            if holds_no_space_of_its_own {
                self.give_space_back_to(pane_id);
            }
            return self.panes_to_hide.unset_hidden_bar(&pane_id);
        }
        if self.panes_to_hide.is_hidden_bar(&pane_id) {
            return false;
        }
        let changed = self.panes_to_hide.set_hidden_bar(pane_id);
        if changed {
            self.move_clients_out_of_pane(pane_id);
        }
        changed
    }
    fn give_space_back_to(&mut self, pane_id: PaneId) {
        let Some(space) = self
            .panes
            .get(&pane_id)
            .map(|pane| pane.position_and_size())
        else {
            return;
        };
        for (neighbor_id, geom) in self.geoms_with_spaces_given_back(&[space]) {
            if neighbor_id == pane_id {
                continue;
            }
            if let Some(neighbor) = self.panes.get_mut(&neighbor_id) {
                neighbor.set_geom(geom);
            }
        }
    }
    pub fn pane_is_hidden_bar(&self, pane_id: &PaneId) -> bool {
        self.panes_to_hide.is_hidden_bar(pane_id)
    }
    pub fn hidden_bar_ids(&self) -> Vec<PaneId> {
        self.panes
            .keys()
            .filter(|pane_id| self.panes_to_hide.is_hidden_bar(pane_id))
            .copied()
            .collect()
    }
    pub fn unfocus_all_panes(&mut self) {
        let connected_clients = self.connected_clients.borrow().clone();
        self.active_panes
            .unfocus_all_panes(&mut self.panes, &connected_clients);
    }
    pub fn focus_all_panes(&mut self) {
        let connected_clients = self.connected_clients.borrow().clone();
        self.active_panes
            .focus_all_panes(&mut self.panes, &connected_clients);
    }
    pub fn drain(&mut self) -> BTreeMap<PaneId, Box<dyn Pane>> {
        self.unset_fullscreen();
        match self.panes.iter().next().map(|(pid, _p)| *pid) {
            Some(first_pid) => self.panes.split_off(&first_pid),
            None => BTreeMap::new(),
        }
    }
    pub fn active_panes(&self) -> ActivePanes {
        self.active_panes.clone()
    }
    pub fn set_active_panes(&mut self, active_panes: ActivePanes) {
        self.active_panes = active_panes;
    }
    pub fn move_client_focus_to_existing_panes(&mut self) {
        let existing_pane_ids: Vec<PaneId> = self.panes.keys().copied().collect();
        let nonexisting_panes_that_are_focused = self
            .active_panes
            .values()
            .filter(|pane_id| !existing_pane_ids.contains(pane_id))
            .copied()
            .collect::<Vec<_>>();
        for pane_id in nonexisting_panes_that_are_focused {
            self.move_clients_out_of_pane(pane_id);
        }
    }
    pub fn move_clients_between_panes(&mut self, from_pane_id: PaneId, to_pane_id: PaneId) {
        let clients_in_pane: Vec<ClientId> = self
            .active_panes
            .iter()
            .filter(|(_cid, pid)| **pid == from_pane_id)
            .map(|(cid, _pid)| *cid)
            .collect();
        for client_id in clients_in_pane {
            self.active_panes.remove(&client_id, &mut self.panes);
            self.active_panes
                .insert(client_id, to_pane_id, &mut self.panes);
        }
    }
    fn reset_boundaries(&mut self) {
        self.client_id_to_boundaries.clear();
    }
    pub fn get_plugin_pane_id(&self, run_plugin_or_alias: &RunPluginOrAlias) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|(_id, pane)| run_plugin_or_alias.is_equivalent_to_run(pane.invoked_with()))
            .map(|(id, _)| *id)
    }
    pub fn pane_info(&self, current_pane_group: &HashMap<ClientId, Vec<PaneId>>) -> Vec<PaneInfo> {
        let mut pane_infos = vec![];
        for (pane_id, pane) in self.panes.iter() {
            let mut pane_info_for_pane = pane_info_for_pane(pane_id, pane, &current_pane_group);
            let is_focused = self.active_panes.pane_id_is_focused(pane_id);
            pane_info_for_pane.is_floating = false;
            pane_info_for_pane.is_suppressed = false;
            pane_info_for_pane.is_collapsed = self.panes_to_hide.is_covered(pane_id);
            pane_info_for_pane.is_focused = is_focused;
            pane_info_for_pane.is_fullscreen = is_focused && self.fullscreen_is_active();
            pane_infos.push(pane_info_for_pane);
        }
        pane_infos
    }

    pub fn pane_id_is_focused(&self, pane_id: &PaneId) -> bool {
        self.active_panes.pane_id_is_focused(pane_id)
    }

    pub fn update_pane_themes(&mut self, theme: Styling) {
        self.style.colors = theme;
        for pane in self.panes.values_mut() {
            pane.update_theme(theme);
        }
    }
    pub fn update_pane_arrow_fonts(&mut self, should_support_arrow_fonts: bool) {
        for pane in self.panes.values_mut() {
            pane.update_arrow_fonts(should_support_arrow_fonts);
        }
    }
    pub fn update_pane_kitty_host_support(&mut self, supported: KittyHostSupport) {
        for pane in self.panes.values_mut() {
            pane.update_kitty_host_support(supported);
        }
    }
    pub fn update_pane_sixel_host_support(&mut self, supported: bool) {
        for pane in self.panes.values_mut() {
            pane.update_sixel_host_support(supported);
        }
    }
    pub fn update_pane_rounded_corners(&mut self, rounded_corners: bool) {
        self.style.rounded_corners = rounded_corners;
        for pane in self.panes.values_mut() {
            pane.update_rounded_corners(rounded_corners);
        }
    }
    pub fn update_border_styles(
        &mut self,
        border_style: BorderStyle,
        floating_border_style: BorderStyle,
    ) {
        self.style.border_style = border_style;
        self.style.floating_border_style = floating_border_style;
        for pane in self.panes.values_mut() {
            pane.invalidate_frame_cache();
        }
    }
    pub fn stack_panes(
        &mut self,
        root_pane_id: PaneId,
        pane_count_in_stack: usize,
    ) -> Vec<PaneGeom> {
        StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .new_stack(root_pane_id, pane_count_in_stack)
    }
    fn is_connected(&self, client_id: &ClientId) -> bool {
        self.connected_clients.borrow().contains(&client_id)
    }
    pub fn stacked_pane_ids_under_and_over_flexible_panes(
        &mut self,
    ) -> Result<(HashSet<PaneId>, HashSet<PaneId>)> {
        StackedPanes::new_from_btreemap(&mut self.panes, &self.panes_to_hide)
            .stacked_pane_ids_under_and_over_flexible_panes()
    }
    pub fn next_selectable_pane_id_above(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let include_panes_in_stack = true;
        pane_grid.next_selectable_pane_id_above(&pane_id, include_panes_in_stack)
    }
    pub fn next_selectable_pane_id_below(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        let include_panes_in_stack = true;
        pane_grid.next_selectable_pane_id_below(&pane_id, include_panes_in_stack)
    }
    pub fn next_selectable_pane_id_to_the_left(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.next_selectable_pane_id_to_the_left(&pane_id)
    }
    pub fn next_selectable_pane_id_to_the_right(&mut self, pane_id: &PaneId) -> Option<PaneId> {
        let pane_grid = TiledPaneGrid::new(
            &mut self.panes,
            &self.panes_to_hide,
            *self.display_area.borrow(),
            *self.viewport.borrow(),
        );
        pane_grid.next_selectable_pane_id_to_the_right(&pane_id)
    }
}

#[allow(clippy::borrowed_box)]
pub fn is_inside_viewport(viewport: &Viewport, pane: &Box<dyn Pane>) -> bool {
    let pane_position_and_size = pane.current_geom();
    pane_position_and_size.y >= viewport.y
        && pane_position_and_size.y + pane_position_and_size.rows.as_usize()
            <= viewport.y + viewport.rows
}

pub fn pane_geom_is_inside_viewport(viewport: &Viewport, geom: &PaneGeom) -> bool {
    geom.y >= viewport.y
        && geom.y + geom.rows.as_usize() <= viewport.y + viewport.rows
        && geom.x >= viewport.x
        && geom.x + geom.cols.as_usize() <= viewport.x + viewport.cols
}

/// Takes the panes that hold a collapsed pane's space off it again, so that they are where
/// they were before it collapsed.
///
/// A pane that can be resized grew over the space, and is shrunk back off it. A pane of a
/// fixed size could not grow: the solve slid it towards the space instead, along with
/// everything between it and the pane that did grow. Those are moved back past the space,
/// each one pushing the next, until the pane that grew makes room for them.
///
/// `places` goes with `geoms`: where each pane was the last time the collapsed pane took
/// part in the layout, if that is known.
fn take_neighbors_off_collapsed_space(
    geoms: &mut [PaneGeom],
    places: &[Option<PaneGeom>],
    space: &PaneGeom,
) {
    let shrink_off_space = |geoms: &mut [PaneGeom], index: usize, direction| {
        if let Some(shrunk) = shrink_span_off(
            span_along(&geoms[index], direction),
            span_along(space, direction),
        ) {
            geoms[index] = with_span_along(geoms[index], direction, shrunk);
        }
    };
    let mut slid_into_space = vec![];
    for index in 0..geoms.len() {
        let Some((direction, towards_end)) =
            way_off_collapsed_space(geoms, index, places[index].as_ref(), space)
        else {
            continue;
        };
        if is_fixed_along(&geoms[index], direction) {
            slid_into_space.push((index, direction, towards_end));
        } else {
            shrink_off_space(geoms, index, direction);
        }
    }
    // the furthest from the space goes first: each one that moves back pushes those before
    // it further on, which is what keeps them in their order
    slid_into_space.sort_by_key(|(index, direction, towards_end)| {
        let start = span_along(&geoms[*index], *direction).0 as isize;
        if *towards_end {
            -start
        } else {
            start
        }
    });
    for (index, direction, towards_end) in slid_into_space {
        let mut moved = geoms.to_vec();
        if move_pane_past(&mut moved, index, space, space, direction, towards_end) {
            geoms.copy_from_slice(&moved);
        } else {
            // nothing lined up with the space can make room for it: it loses the part of it
            // that is on the space, rather than be left on top of the collapsed pane
            shrink_off_space(geoms, index, direction);
        }
    }
}

/// Which way a pane gets off a collapsed pane's space, if it is on it at all: along which
/// direction, and whether towards the end of it. `place` is where the pane was the last time
/// the collapsed pane took part in the layout, if that is known.
fn way_off_collapsed_space(
    geoms: &[PaneGeom],
    index: usize,
    place: Option<&PaneGeom>,
    space: &PaneGeom,
) -> Option<(SplitDirection, bool)> {
    let geom = &geoms[index];
    if !geoms_overlap(geom, space) {
        return None;
    }
    let room_is_beyond_space = |direction: SplitDirection, towards_end: bool| {
        let (space_start, space_end) = span_along(space, direction);
        geoms.iter().any(|other| {
            let (start, end) = span_along(other, direction);
            let reaches_beyond_space = if towards_end {
                end > space_end
            } else {
                start < space_start
            };
            reaches_beyond_space
                && !is_fixed_along(other, direction)
                && is_lined_up_with(other, space, direction)
        })
    };
    let within_space_columns = is_lined_up_with(geom, space, SplitDirection::Vertical);
    let within_space_rows = is_lined_up_with(geom, space, SplitDirection::Horizontal);
    match (within_space_columns, within_space_rows) {
        // above or below the space, having taken its rows
        (true, false) => Some((SplitDirection::Vertical, geom.y >= space.y)),
        // beside the space, having taken its columns
        (false, true) => Some((SplitDirection::Horizontal, geom.x >= space.x)),
        // wholly within the space: this pane did not grow over it but slid into it, and
        // goes back towards the pane that grew in its stead. Where it is within the space
        // does not say which side it slid in from when a pane grew on both sides, so it goes
        // back to the side it was on before, when that is known. Otherwise it goes to the end
        // first, where solving the layout again from where the panes are puts it
        (true, true) => {
            let was_on_that_side = |(direction, towards_end): &(SplitDirection, bool)| {
                place.is_some_and(|place| {
                    let (start, end) = span_along(place, *direction);
                    let (space_start, space_end) = span_along(space, *direction);
                    if *towards_end {
                        space_end <= start
                    } else {
                        end <= space_start
                    }
                })
            };
            let mut ways: Vec<(SplitDirection, bool)> =
                [SplitDirection::Horizontal, SplitDirection::Vertical]
                    .into_iter()
                    .filter(|direction| is_fixed_along(geom, *direction))
                    .flat_map(|direction| [(direction, true), (direction, false)])
                    .collect();
            ways.sort_by_key(|way| !was_on_that_side(way));
            ways.into_iter()
                .find(|(direction, towards_end)| room_is_beyond_space(*direction, *towards_end))
        },
        (false, false) => None,
    }
}

/// Moves a pane past `obstacle` along `direction`, and whatever it lands on out of its way
/// in turn: a pane that can be resized makes room for it, one of a fixed size moves on past
/// it.
///
/// Says whether this could be done with the panes lined up with `space`. When it could not,
/// `geoms` is left partly changed and is not to be used.
fn move_pane_past(
    geoms: &mut [PaneGeom],
    index: usize,
    obstacle: &PaneGeom,
    space: &PaneGeom,
    direction: SplitDirection,
    towards_end: bool,
) -> bool {
    let (start, end) = span_along(&geoms[index], direction);
    let (obstacle_start, obstacle_end) = span_along(obstacle, direction);
    let size = end - start;
    let far_edge = geoms
        .iter()
        .map(|geom| span_along(geom, direction).1)
        .max()
        .unwrap_or(end);
    let start = if towards_end {
        Some(obstacle_end).filter(|start| start + size <= far_edge)
    } else {
        obstacle_start.checked_sub(size)
    };
    let Some(start) = start else {
        return false;
    };
    let moved = with_span_along(geoms[index], direction, (start, start + size));
    geoms[index] = moved;
    for other in 0..geoms.len() {
        if other == index || !geoms_overlap(&geoms[other], &moved) {
            continue;
        }
        if !is_lined_up_with(&geoms[other], space, direction) {
            return false;
        }
        let (other_start, other_end) = span_along(&geoms[other], direction);
        let room_left = if towards_end {
            (start + size, other_end)
        } else {
            (other_start, start)
        };
        if !is_fixed_along(&geoms[other], direction) && room_left.0 < room_left.1 {
            geoms[other] = with_span_along(geoms[other], direction, room_left);
        } else if !move_pane_past(geoms, other, &moved, space, direction, towards_end) {
            return false;
        }
    }
    true
}

/// Where a pane starts and ends along `direction`: its columns for `Horizontal` and its rows
/// for `Vertical`, as in the resizer.
fn span_along(geom: &PaneGeom, direction: SplitDirection) -> (usize, usize) {
    match direction {
        SplitDirection::Horizontal => (geom.x, geom.x + geom.cols.as_usize()),
        SplitDirection::Vertical => (geom.y, geom.y + geom.rows.as_usize()),
    }
}

fn with_span_along(
    mut geom: PaneGeom,
    direction: SplitDirection,
    (start, end): (usize, usize),
) -> PaneGeom {
    match direction {
        SplitDirection::Horizontal => {
            geom.x = start;
            geom.cols.set_inner(end - start);
        },
        SplitDirection::Vertical => {
            geom.y = start;
            geom.rows.set_inner(end - start);
        },
    }
    geom
}

fn is_fixed_along(geom: &PaneGeom, direction: SplitDirection) -> bool {
    match direction {
        SplitDirection::Horizontal => geom.cols.is_fixed(),
        SplitDirection::Vertical => geom.rows.is_fixed(),
    }
}

/// Whether a pane lies within the stretch of the tab that a collapsed pane's space runs
/// along in `direction`: the panes it traded space with in that direction all do.
fn is_lined_up_with(geom: &PaneGeom, space: &PaneGeom, direction: SplitDirection) -> bool {
    let (start, end) = span_along(geom, !direction);
    let (space_start, space_end) = span_along(space, !direction);
    space_start <= start && end <= space_end
}

fn geoms_overlap(geom: &PaneGeom, other: &PaneGeom) -> bool {
    [SplitDirection::Horizontal, SplitDirection::Vertical]
        .into_iter()
        .all(|direction| {
            let (start, end) = span_along(geom, direction);
            let (other_start, other_end) = span_along(other, direction);
            start < other_end && other_start < end
        })
}

fn shrink_span_off(
    (start, end): (usize, usize),
    (space_start, space_end): (usize, usize),
) -> Option<(usize, usize)> {
    let (new_start, new_end) = if start < space_start {
        (start, space_start.min(end))
    } else {
        (space_end.max(start), end)
    };
    if new_end > new_start {
        Some((new_start, new_end))
    } else {
        None
    }
}

fn bounding_geom_of_stack(members: &[(PaneId, PaneGeom)]) -> Option<PaneGeom> {
    let (_, first) = members.first()?;
    let (_, last) = members.last()?;
    let mut bounding = *first;
    // a stack can be resized like the one member of it that can
    if let Some((_, flexible)) = members.iter().find(|(_, geom)| !geom.rows.is_fixed()) {
        bounding.rows = flexible.rows;
    }
    bounding
        .rows
        .set_inner((last.y + last.rows.as_usize()).saturating_sub(first.y));
    Some(bounding)
}

fn fit_stack_members_into(
    members: &[(PaneId, PaneGeom)],
    stack_geom: PaneGeom,
) -> Vec<(PaneId, PaneGeom)> {
    let flexible_position = members
        .iter()
        .position(|(_, geom)| !geom.rows.is_fixed())
        .unwrap_or(0);
    let flexible_rows = stack_geom.rows.as_usize().saturating_sub(members.len()) + 1;
    members
        .iter()
        .enumerate()
        .map(|(i, (pane_id, geom))| {
            let mut fitted = *geom;
            fitted.x = stack_geom.x;
            fitted.cols.set_inner(stack_geom.cols.as_usize());
            if i == flexible_position {
                fitted.rows.set_inner(flexible_rows);
            }
            fitted.y = if i <= flexible_position {
                stack_geom.y + i
            } else {
                stack_geom.y + i + flexible_rows - 1
            };
            (*pane_id, fitted)
        })
        .collect()
}
