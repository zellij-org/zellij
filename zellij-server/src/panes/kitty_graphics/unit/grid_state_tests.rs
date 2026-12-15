use super::{crop_rgba, scale_rgba, KittyGrid, KittyPlacement, KittyVerticalAnchor};
use crate::panes::kitty_graphics::parser::{DecodedImage, KittyCommand, KittyFormat};
use crate::panes::kitty_graphics::store::{InternalImageId, KittyImageStore};
use crate::panes::sixel::PixelRect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use zellij_utils::pane_size::SizeInPixels;

fn rgba_pixel(value: u8) -> [u8; 4] {
    [value, value, value, 255]
}

fn raster(values: &[u8]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| rgba_pixel(*value).to_vec())
        .collect()
}

fn test_grid() -> KittyGrid {
    KittyGrid::new(
        Rc::new(RefCell::new(Some(SizeInPixels {
            width: 10,
            height: 20,
        }))),
        Rc::new(RefCell::new(KittyImageStore::default())),
    )
}

fn test_placement(y: isize, height: usize) -> KittyPlacement {
    KittyPlacement {
        image_id: 1,
        placement_id: 0,
        placement_uid: 0,
        internal_id: 1,
        display_rect: PixelRect {
            x: 0,
            y,
            width: 20,
            height,
        },
        source_rect: PixelRect {
            x: 0,
            y: 0,
            width: 20,
            height,
        },
        emit_x: 0,
        emit_y: 0,
        scaled_px: None,
        source_is_whole_image: false,
        dest_cells: (2, 2),
        cell_offset: (0, 0),
        z_index: 0,
        vertical_anchor: KittyVerticalAnchor {
            canonical_line: 0,
            offset_px_from_line_start: 0,
        },
    }
}

#[test]
fn scale_rgba_identity() {
    let src = raster(&[10, 20, 30, 40]);
    let out = scale_rgba(&src, 2, 2, 2, 2);
    assert_eq!(out, src);
}

#[test]
fn scale_rgba_upscales_constant_pixel() {
    let src = raster(&[123]);
    let out = scale_rgba(&src, 1, 1, 3, 3);
    assert_eq!(out, raster(&[123; 9]));
}

#[test]
fn scale_rgba_bilinear_gradient() {
    let src = raster(&[0, 255]);
    let out = scale_rgba(&src, 2, 1, 4, 1);
    let expected: Vec<u8> = vec![
        0, 0, 0, 255, 64, 64, 64, 255, 191, 191, 191, 255, 255, 255, 255, 255,
    ];
    assert_eq!(out, expected);
}

#[test]
fn crop_rgba_extracts_sub_rect() {
    let src = raster(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    let out = crop_rgba(&src, 4, 4, 1, 1, 2, 2);
    assert_eq!(out, raster(&[5, 6, 9, 10]));
}

#[test]
fn changed_chunks_for_placement_straddling_changed_rect() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(30, 40));
    let mut changed_rects = HashMap::new();
    changed_rects.insert(1, 1);
    let chunks = grid.changed_kitty_chunks_in_viewport(changed_rects, 0, 4, 0, 0);
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.cell_x, 0);
    assert_eq!(chunk.cell_y, 1);
    assert_eq!(chunk.source_px_x, 0);
    assert_eq!(chunk.source_px_y, 0);
    assert_eq!(chunk.source_px_width, 20);
    assert_eq!(chunk.source_px_height, 10);
    assert_eq!(chunk.scaled_image, None);
}

#[test]
fn clear_visible_placements_keeps_history_resident_images() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(0, 40));
    grid.placements.push(test_placement(400, 40));
    grid.clear_visible_placements(20);
    assert_eq!(grid.placement_count(), 1);
    assert_eq!(grid.placements[0].display_rect.y, 0);
}

#[test]
fn clear_all_placements_removes_history_resident_images() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(0, 40));
    grid.placements.push(test_placement(400, 40));
    grid.clear_all_placements();
    assert_eq!(grid.placement_count(), 0);
}

#[test]
fn changed_chunks_for_placement_with_top_scrolled_above_viewport() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(-20, 60));
    let chunks = grid.viewport_kitty_chunks(3, 0, 4, 0, 0);
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.cell_x, 0);
    assert_eq!(chunk.cell_y, 0);
    assert_eq!(chunk.source_px_x, 0);
    assert_eq!(chunk.source_px_y, 20);
    assert_eq!(chunk.source_px_width, 20);
    assert_eq!(chunk.source_px_height, 40);
}

#[test]
fn changed_chunks_shift_cell_coordinates_by_viewport_offsets() {
    let mut grid = test_grid();
    let cell_width = 10usize;
    let cell_height = 20usize;
    let placement_x = 0usize;
    let placement_y = 30usize;
    grid.placements
        .push(test_placement(placement_y as isize, 40));
    let mut changed_rects = HashMap::new();
    changed_rects.insert(1, 1);
    let viewport_x_offset = 5usize;
    let viewport_y_offset = 7usize;
    let chunks = grid.changed_kitty_chunks_in_viewport(
        changed_rects,
        0,
        4,
        viewport_x_offset,
        viewport_y_offset,
    );
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    let expected_cell_x = viewport_x_offset + placement_x / cell_width;
    let expected_cell_y = viewport_y_offset + placement_y / cell_height;
    assert_eq!(chunk.cell_x, expected_cell_x);
    assert_eq!(chunk.cell_y, expected_cell_y);
    assert_eq!(chunk.source_px_x, 0);
    assert_eq!(chunk.source_px_y, 0);
    assert_eq!(chunk.source_px_width, 20);
    assert_eq!(chunk.source_px_height, 10);
}

#[test]
fn changed_chunks_for_scaled_placement_use_variant_space() {
    let mut grid = test_grid();
    let mut placement = test_placement(0, 40);
    placement.scaled_px = Some((20, 40));
    placement.dest_cells = (2, 2);
    grid.placements.push(placement);
    let mut changed_rects = HashMap::new();
    changed_rects.insert(1, 1);
    let chunks = grid.changed_kitty_chunks_in_viewport(changed_rects, 0, 4, 0, 0);
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.cell_y, 1);
    assert_eq!(chunk.source_px_y, 20);
    assert_eq!(chunk.source_px_height, 20);
    assert_eq!(chunk.scaled_image.unwrap().size, (20, 40));
}

#[test]
fn changed_chunks_propagate_emit_offsets_of_clipped_placement() {
    let mut grid = test_grid();
    let mut placement = test_placement(100, 20);
    placement.emit_y = 20;
    grid.placements.push(placement);
    let mut changed_rects = HashMap::new();
    changed_rects.insert(5, 1);
    let chunks = grid.changed_kitty_chunks_in_viewport(changed_rects, 0, 4, 0, 0);
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.cell_y, 5);
    assert_eq!(chunk.source_px_y, 20);
    assert_eq!(chunk.source_px_height, 20);
}

#[test]
fn region_scroll_alt_full_screen_moves_and_clips_at_top() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(40, 40));
    grid.placements.push(test_placement(0, 40));
    grid.placements.push(test_placement(180, 20));
    grid.apply_region_scroll(0, 200, 20, 0, 0, false);
    assert_eq!(grid.placements.len(), 3);
    assert_eq!(grid.placements[0].display_rect.y, 20);
    assert_eq!(grid.placements[0].display_rect.height, 40);
    assert_eq!(grid.placements[0].emit_y, 0);
    assert_eq!(grid.placements[1].display_rect.y, 0);
    assert_eq!(grid.placements[1].display_rect.height, 20);
    assert_eq!(grid.placements[1].emit_y, 20);
    assert_eq!(grid.placements[2].display_rect.y, 160);
}

#[test]
fn region_scroll_top_zero_non_alt_keeps_inside_and_shifts_below() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(0, 20));
    grid.placements.push(test_placement(60, 40));
    grid.placements.push(test_placement(160, 20));
    grid.apply_region_scroll(40, 140, 20, 20, 40, false);
    assert_eq!(grid.placements.len(), 3);
    assert_eq!(grid.placements[0].display_rect.y, 0);
    assert_eq!(grid.placements[1].display_rect.y, 60);
    assert_eq!(grid.placements[1].display_rect.height, 40);
    assert_eq!(grid.placements[2].display_rect.y, 180);
}

#[test]
fn region_scroll_inner_region_moves_inside_and_clips_straddler() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(40, 20));
    grid.placements.push(test_placement(80, 40));
    grid.placements.push(test_placement(0, 20));
    grid.apply_region_scroll(20, 100, 20, 0, 0, false);
    assert_eq!(grid.placements.len(), 3);
    assert_eq!(grid.placements[0].display_rect.y, 20);
    assert_eq!(grid.placements[0].display_rect.height, 20);
    assert_eq!(grid.placements[1].display_rect.y, 100);
    assert_eq!(grid.placements[1].display_rect.height, 20);
    assert_eq!(grid.placements[1].emit_y, 20);
    assert_eq!(grid.placements[2].display_rect.y, 0);
}

#[test]
fn region_scroll_reaps_placement_scrolled_out_of_region() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(20, 20));
    grid.apply_region_scroll(20, 100, 20, 0, 0, false);
    assert_eq!(grid.placements.len(), 0);
}

#[test]
fn reverse_index_region_scroll_clips_bottom_of_straddler() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(40, 40));
    grid.apply_region_scroll(0, 80, -20, 0, 0, false);
    assert_eq!(grid.placements.len(), 1);
    let placement = &grid.placements[0];
    assert_eq!(placement.display_rect.y, 60);
    assert_eq!(placement.display_rect.height, 20);
    assert_eq!(placement.emit_y, 0);
    assert_eq!(placement.source_rect.y, 0);
}

#[test]
fn reverse_index_region_scroll_reaps_fully_below_margin() {
    let mut grid = test_grid();
    grid.placements.push(test_placement(60, 20));
    grid.apply_region_scroll(0, 80, -20, 0, 0, false);
    assert_eq!(grid.placements.len(), 0);
}

fn transmitted(
    grid: &mut KittyGrid,
    width: u32,
    height: u32,
) -> (u32, super::super::store::InternalImageId) {
    let command = KittyCommand {
        image_id: Some(1),
        pixel_width: Some(width),
        pixel_height: Some(height),
        ..Default::default()
    };
    let image = DecodedImage {
        bytes: vec![0u8; (width * height * 4) as usize],
        width,
        height,
        format: KittyFormat::Rgba32,
    };
    let pane_image_id = grid.transmit(&command, image).expect("a transmission");
    let internal = grid.pane_image_id_map()[&pane_image_id];
    (pane_image_id, internal)
}

#[test]
fn an_unscaled_placement_emits_from_its_source_rectangle() {
    let mut grid = test_grid();
    let (pane_image_id, internal) = transmitted(&mut grid, 64, 64);
    let command = KittyCommand {
        image_id: Some(1),
        source_x: 8,
        source_y: 10,
        source_w: 16,
        source_h: 20,
        ..Default::default()
    };
    let cell = SizeInPixels {
        width: 10,
        height: 20,
    };
    grid.place(
        pane_image_id,
        internal,
        &command,
        (0, 0),
        cell,
        KittyVerticalAnchor {
            canonical_line: 0,
            offset_px_from_line_start: 0,
        },
    )
    .expect("a placement");

    let mut changed_rects = HashMap::new();
    changed_rects.insert(0, 2);
    let chunks = grid.changed_kitty_chunks_in_viewport(changed_rects, 0, 40, 0, 0);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].source_px_x, 8);
    assert_eq!(chunks[0].source_px_y, 10);
    assert_eq!(chunks[0].source_px_width, 16);
    assert_eq!(chunks[0].source_px_height, 20);
}

#[test]
fn a_scaled_placement_emits_from_the_origin_of_its_cropped_variant() {
    let mut grid = test_grid();
    let (pane_image_id, internal) = transmitted(&mut grid, 64, 64);
    let command = KittyCommand {
        image_id: Some(1),
        source_x: 8,
        source_y: 10,
        source_w: 16,
        source_h: 20,
        columns: 2,
        rows: 2,
        ..Default::default()
    };
    let cell = SizeInPixels {
        width: 10,
        height: 20,
    };
    grid.place(
        pane_image_id,
        internal,
        &command,
        (0, 0),
        cell,
        KittyVerticalAnchor {
            canonical_line: 0,
            offset_px_from_line_start: 0,
        },
    )
    .expect("a placement");

    let placement = &grid.placements()[0];
    assert_eq!(placement.emit_x, 0);
    assert_eq!(placement.emit_y, 0);
    assert_eq!(placement.source_rect.x, 8);
    assert_eq!(placement.source_rect.y, 10);
}

fn transmitted_pixels(grid: &mut KittyGrid, width: u32, height: u32) -> (u32, InternalImageId) {
    let command = KittyCommand {
        image_id: Some(1),
        pixel_width: Some(width),
        pixel_height: Some(height),
        ..Default::default()
    };
    let image = DecodedImage {
        bytes: (0..width * height * 4)
            .map(|index| (index * 7 % 251) as u8)
            .collect(),
        width,
        height,
        format: KittyFormat::Rgba32,
    };
    let pane_image_id = grid.transmit(&command, image).expect("a transmission");
    let internal = grid.pane_image_id_map()[&pane_image_id];
    (pane_image_id, internal)
}

fn placed(
    grid: &mut KittyGrid,
    image: (u32, InternalImageId),
    command: &KittyCommand,
) -> (u16, u16) {
    grid.place(
        image.0,
        image.1,
        command,
        (0, 0),
        SizeInPixels {
            width: 10,
            height: 20,
        },
        KittyVerticalAnchor {
            canonical_line: 0,
            offset_px_from_line_start: 0,
        },
    )
    .expect("a placement")
}

#[test]
fn a_placement_sized_to_its_whole_image_keeps_no_scaled_variant() {
    let mut grid = test_grid();
    let image = transmitted_pixels(&mut grid, 20, 40);
    let command = KittyCommand {
        image_id: Some(1),
        columns: 2,
        rows: 2,
        ..Default::default()
    };
    assert_eq!(placed(&mut grid, image, &command), (2, 2));

    assert_eq!(grid.placements()[0].scaled_image(), None);
    {
        let store = grid.kitty_image_store.borrow();
        let stored = store.get(image.1).expect("the image");
        assert!(stored.scaled_variants.is_empty());
        assert_eq!(store.total_bytes(), 20 * 40 * 4);
        let rescaled = scale_rgba(
            &crop_rgba(&stored.rgba, 20, 40, 0, 0, 20, 40),
            20,
            40,
            20,
            40,
        );
        assert_eq!(stored.rgba, rescaled);
    }
    let chunks = grid.viewport_kitty_chunks(2, 0, 40, 0, 0);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].scaled_image, None);
    assert_eq!(chunks[0].source_px_x, 0);
    assert_eq!(chunks[0].source_px_y, 0);
    assert_eq!(chunks[0].source_px_width, 20);
    assert_eq!(chunks[0].source_px_height, 40);
}

#[test]
fn a_placement_sized_to_its_whole_image_keeps_its_columns_and_rows_with_a_cell_offset() {
    let mut grid = test_grid();
    let image = transmitted_pixels(&mut grid, 20, 40);
    let command = KittyCommand {
        image_id: Some(1),
        columns: 2,
        rows: 2,
        cell_offset_x: 3,
        cell_offset_y: 5,
        ..Default::default()
    };
    assert_eq!(placed(&mut grid, image, &command), (2, 2));

    let placement = &grid.placements()[0];
    assert_eq!(placement.dest_cells, (2, 2));
    assert_eq!(placement.cell_offset, (3, 5));
    assert_eq!(
        placement.display_rect,
        PixelRect {
            x: 3,
            y: 5,
            width: 20,
            height: 40,
        }
    );
    assert_eq!(placement.scaled_image(), None);
}

#[test]
fn a_placement_sized_to_a_part_of_its_image_keeps_the_cropped_pixels() {
    let mut grid = test_grid();
    let image = transmitted_pixels(&mut grid, 64, 64);
    let command = KittyCommand {
        image_id: Some(1),
        source_x: 8,
        source_y: 10,
        source_w: 20,
        source_h: 40,
        columns: 2,
        rows: 2,
        ..Default::default()
    };
    assert_eq!(placed(&mut grid, image, &command), (2, 2));

    let key = grid.placements()[0]
        .scaled_image()
        .expect("a variant of the source rectangle");
    assert_eq!(key.size, (20, 40));
    let store = grid.kitty_image_store.borrow();
    let cropped = crop_rgba(
        &store.get(image.1).expect("the image").rgba,
        64,
        64,
        8,
        10,
        20,
        40,
    );
    let variant = store.scaled_variant(image.1, key).expect("the variant");
    assert_eq!(variant, cropped.as_slice());
    assert_eq!(variant, scale_rgba(&cropped, 20, 40, 20, 40).as_slice());
}

#[test]
fn a_placement_with_other_columns_and_rows_than_its_image_is_scaled() {
    let mut grid = test_grid();
    let image = transmitted_pixels(&mut grid, 20, 40);
    let command = KittyCommand {
        image_id: Some(1),
        columns: 3,
        rows: 1,
        ..Default::default()
    };
    assert_eq!(placed(&mut grid, image, &command), (3, 1));

    let key = grid.placements()[0]
        .scaled_image()
        .expect("a scaled variant");
    assert_eq!(key.size, (30, 20));
    {
        let store = grid.kitty_image_store.borrow();
        let stored = store.get(image.1).expect("the image");
        let scaled = scale_rgba(
            &crop_rgba(&stored.rgba, 20, 40, 0, 0, 20, 40),
            20,
            40,
            30,
            20,
        );
        assert_eq!(
            store.scaled_variant(image.1, key).expect("the variant"),
            scaled.as_slice()
        );
    }
    let chunks = grid.viewport_kitty_chunks(1, 0, 40, 0, 0);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].scaled_image, Some(key));
}

#[test]
fn a_cell_size_change_scales_a_placement_away_from_the_size_of_its_image_and_back() {
    let cell = Rc::new(RefCell::new(Some(SizeInPixels {
        width: 10,
        height: 20,
    })));
    let mut grid = KittyGrid::new(
        cell.clone(),
        Rc::new(RefCell::new(KittyImageStore::default())),
    );
    let image = transmitted_pixels(&mut grid, 20, 40);
    let command = KittyCommand {
        image_id: Some(1),
        columns: 2,
        rows: 2,
        ..Default::default()
    };
    placed(&mut grid, image, &command);
    assert_eq!(grid.placements()[0].scaled_image(), None);

    *cell.borrow_mut() = Some(SizeInPixels {
        width: 15,
        height: 30,
    });
    grid.character_cell_size_possibly_changed();
    let key = grid.placements()[0]
        .scaled_image()
        .expect("a scaled variant");
    assert_eq!(key.size, (30, 60));
    {
        let store = grid.kitty_image_store.borrow();
        let stored = store.get(image.1).expect("the image");
        let scaled = scale_rgba(&stored.rgba, 20, 40, 30, 60);
        assert_eq!(
            store.scaled_variant(image.1, key).expect("the variant"),
            scaled.as_slice()
        );
    }

    *cell.borrow_mut() = Some(SizeInPixels {
        width: 10,
        height: 20,
    });
    grid.character_cell_size_possibly_changed();
    assert_eq!(grid.placements()[0].scaled_image(), None);
    let store = grid.kitty_image_store.borrow();
    assert!(store
        .get(image.1)
        .expect("the image")
        .scaled_variants
        .is_empty());
    assert_eq!(store.total_bytes(), 20 * 40 * 4);
}
