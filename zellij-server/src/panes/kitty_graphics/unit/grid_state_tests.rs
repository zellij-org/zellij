use super::{
    crop_rgba, scale_rgba, KittyGrid, KittyPlacement, KittyVerticalAnchor, PlacementScale,
};
use crate::panes::kitty_graphics::parser::{DecodedImage, KittyCommand, KittyFormat};
use crate::panes::kitty_graphics::store::{KittyImageStore, ScaledImageKey};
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
        scale: PlacementScale::None,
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
    placement.scale = PlacementScale::Raster(ScaledImageKey {
        source: placement.source_rect,
        size: (20, 40),
    });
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

#[test]
fn single_cell_placements_leave_their_scaling_to_the_host() {
    let mut grid = test_grid();
    let (pane_image_id, internal) = transmitted(&mut grid, 64, 64);
    let cell = SizeInPixels {
        width: 10,
        height: 20,
    };
    let anchor = KittyVerticalAnchor {
        canonical_line: 0,
        offset_px_from_line_start: 0,
    };
    for column in 0..3u32 {
        let command = KittyCommand {
            image_id: Some(1),
            placement_id: Some(column + 1),
            source_x: 8 * column,
            source_y: 10,
            source_w: 8,
            source_h: 19,
            columns: 1,
            rows: 1,
            ..Default::default()
        };
        grid.place(
            pane_image_id,
            internal,
            &command,
            (column as usize * 10, 0),
            cell,
            anchor,
        )
        .expect("a placement");
    }

    assert_eq!(grid.placements().len(), 3);
    assert!(grid.placements().iter().all(|p| p.host_scale().is_some()));
    // no scaled copy of the image was rasterized
    assert_eq!(grid.kitty_image_store.borrow().total_bytes(), 64 * 64 * 4,);

    let mut changed_rects = HashMap::new();
    changed_rects.insert(0, 1);
    let mut chunks = grid.changed_kitty_chunks_in_viewport(changed_rects, 0, 40, 0, 0);
    chunks.sort_by_key(|chunk| chunk.cell_x);
    assert_eq!(chunks.len(), 3);
    for (column, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk.cell_x, column);
        assert_eq!(chunk.scaled_image, None);
        assert_eq!(
            (chunk.source_px_x, chunk.source_px_y),
            (0, 0),
            "geometry is in display space, like that of a scaled placement"
        );
        assert_eq!((chunk.source_px_width, chunk.source_px_height), (10, 20));
        let host_scale = chunk.host_scale.expect("scaling deferred to the host");
        assert_eq!((host_scale.cols, host_scale.rows), (1, 1));
        assert_eq!(host_scale.key.size, (10, 20));
        assert_eq!(
            host_scale.key.source,
            PixelRect {
                x: 8 * column,
                y: 10,
                width: 8,
                height: 19,
            }
        );
    }
}

fn place_scaled(grid: &mut KittyGrid, command: KittyCommand) {
    let (pane_image_id, internal) = transmitted(grid, 64, 64);
    let cell = SizeInPixels {
        width: 10,
        height: 20,
    };
    let anchor = KittyVerticalAnchor {
        canonical_line: 0,
        offset_px_from_line_start: 0,
    };
    let command = KittyCommand {
        image_id: Some(1),
        ..command
    };
    grid.place(pane_image_id, internal, &command, (0, 0), cell, anchor)
        .expect("a placement");
}

fn changed_chunks(
    grid: &KittyGrid,
    scrollback_lines: usize,
    viewport_cells: usize,
) -> Vec<crate::panes::kitty_graphics::KittyImageChunk> {
    let mut changed_rects = HashMap::new();
    changed_rects.insert(0, 10);
    grid.changed_kitty_chunks_in_viewport(changed_rects, scrollback_lines, viewport_cells, 0, 0)
}

#[test]
fn a_placement_of_many_cells_leaves_its_scaling_to_the_host() {
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 10,
            rows: 4,
            ..Default::default()
        },
    );
    assert!(grid.placements()[0].host_scale().is_some());
    assert_eq!(grid.kitty_image_store.borrow().total_bytes(), 64 * 64 * 4);
    let chunks = changed_chunks(&grid, 0, 40);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].scaled_image, None);
    let host_scale = chunks[0]
        .whole_host_scale()
        .expect("shows the whole placement");
    assert_eq!((host_scale.cols, host_scale.rows), (10, 4));
    assert_eq!(host_scale.key.size, (100, 80));
}

#[test]
fn a_placement_the_host_cannot_scale_exactly_is_rasterized() {
    // with an offset into the cell
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 10,
            rows: 4,
            cell_offset_x: 3,
            ..Default::default()
        },
    );
    assert!(grid.placements()[0].host_scale().is_none());
    assert!(grid.kitty_image_store.borrow().total_bytes() > 64 * 64 * 4);
    assert!(changed_chunks(&grid, 0, 40)[0].scaled_image.is_some());
    // with a height derived from the aspect ratio that ends in the middle of a cell
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 5,
            rows: 0,
            source_w: 30,
            source_h: 40,
            ..Default::default()
        },
    );
    assert!(grid.placements()[0].host_scale().is_none());
    assert!(changed_chunks(&grid, 0, 40)[0].scaled_image.is_some());
}

#[test]
fn a_large_source_shrunk_to_a_few_cells_is_rasterized_as_before() {
    // 64x64 pixels shown in 4x2 cells (40x40): the raster is smaller than the source
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 4,
            rows: 2,
            ..Default::default()
        },
    );
    assert!(grid.placements()[0].host_scale().is_none());
    assert!(grid.placements()[0].scaled_image().is_some());
    assert!(grid.kitty_image_store.borrow().total_bytes() > 64 * 64 * 4);
    assert!(changed_chunks(&grid, 0, 40)[0].scaled_image.is_some());
}

#[test]
fn a_source_near_the_size_it_is_shown_at_is_scaled_by_the_host() {
    // 64x64 pixels in 6x3 cells (60x60), and in 8x4 cells (80x80), ie. up to twice the area
    for (columns, rows) in [(6, 3), (8, 4), (3, 3)] {
        let mut grid = test_grid();
        place_scaled(
            &mut grid,
            KittyCommand {
                columns,
                rows,
                ..Default::default()
            },
        );
        let host_scaled = grid.placements()[0].host_scale().is_some();
        // 3x3 cells are 30x60 pixels, which the 64x64 source (4096) exceeds twice
        assert_eq!(host_scaled, (columns, rows) != (3, 3));
    }
}

#[test]
fn a_small_source_blown_up_is_scaled_by_the_host_only_if_it_can_be_cropped_exactly() {
    // 64x64 pixels over 30x4 cells (300x80): enlarged almost five times across, so cropping it
    // at a cell edge would round to a whole source pixel, several screen pixels off
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 30,
            rows: 4,
            ..Default::default()
        },
    );
    assert!(grid.placements()[0].host_scale().is_none());
    assert!(changed_chunks(&grid, 0, 40)[0].scaled_image.is_some());
    // the same enlargement over 32x4 cells, two source pixels to a cell, crops exactly
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 32,
            rows: 4,
            ..Default::default()
        },
    );
    assert!(grid.placements()[0].host_scale().is_some());
}

#[test]
fn a_host_scaled_placement_that_is_partly_out_of_view_cannot_be_scaled_by_the_host() {
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 10,
            rows: 4,
            ..Default::default()
        },
    );
    // two lines scrolled out above the viewport
    let scrolled = changed_chunks(&grid, 2, 40);
    assert_eq!(scrolled.len(), 1);
    assert!(scrolled[0].host_scale.is_some());
    assert_eq!(scrolled[0].whole_host_scale(), None);
    // the host shows the two rows left of it, and nothing was rasterized for them
    let crop = scrolled[0].host_crop().expect("a crop for the host");
    assert_eq!((crop.cols, crop.rows), (10, 2));
    assert_eq!(
        crop.source,
        PixelRect {
            x: 0,
            y: 32,
            width: 64,
            height: 32
        }
    );
    assert_eq!(grid.kitty_image_store.borrow().total_bytes(), 64 * 64 * 4);
    // a pane narrower than the placement shows its left 6 columns
    let narrow_crop = changed_chunks(&grid, 0, 6)[0].host_crop().unwrap();
    assert_eq!((narrow_crop.cols, narrow_crop.rows), (6, 4));
    assert_eq!((narrow_crop.source.x, narrow_crop.source.width), (0, 38));
    // a pane narrower than the placement
    let narrow = changed_chunks(&grid, 0, 6);
    assert_eq!(narrow[0].whole_host_scale(), None);
    // a viewport that ends in the middle of it
    let mut changed_rects = HashMap::new();
    changed_rects.insert(0, 2);
    let short = grid.changed_kitty_chunks_in_viewport(changed_rects, 0, 40, 0, 0);
    assert_eq!(short[0].whole_host_scale(), None);
}

#[test]
fn a_cell_size_change_keeps_host_scaled_placements_host_scaled() {
    let mut grid = test_grid();
    place_scaled(
        &mut grid,
        KittyCommand {
            columns: 10,
            rows: 4,
            ..Default::default()
        },
    );
    grid.character_cell_size_possibly_changed();
    *grid.character_cell_size.borrow_mut() = Some(SizeInPixels {
        width: 12,
        height: 24,
    });
    grid.character_cell_size_possibly_changed();
    assert!(grid.placements()[0].host_scale().is_some());
    let chunks = changed_chunks(&grid, 0, 40);
    let host_scale = chunks[0].whole_host_scale().expect("whole placement");
    assert_eq!(host_scale.key.size, (120, 96));
    assert_eq!(grid.kitty_image_store.borrow().total_bytes(), 64 * 64 * 4);
}

#[test]
fn replacing_a_placement_keeps_a_single_copy_after_placements_were_removed() {
    let mut grid = test_grid();
    let (pane_image_id, internal) = transmitted(&mut grid, 64, 64);
    let cell = SizeInPixels {
        width: 10,
        height: 20,
    };
    let anchor = KittyVerticalAnchor {
        canonical_line: 0,
        offset_px_from_line_start: 0,
    };
    let place = |grid: &mut KittyGrid, placement_id: u32| {
        let command = KittyCommand {
            image_id: Some(1),
            placement_id: Some(placement_id),
            columns: 1,
            rows: 1,
            ..Default::default()
        };
        grid.place(pane_image_id, internal, &command, (0, 0), cell, anchor)
            .expect("a placement");
    };
    place(&mut grid, 1);
    place(&mut grid, 2);
    place(&mut grid, 1);
    assert_eq!(grid.placements().len(), 2);
    grid.retain_placements(|placement| placement.placement_id != 1);
    assert_eq!(grid.placements().len(), 1);
    place(&mut grid, 1);
    place(&mut grid, 2);
    place(&mut grid, 3);
    let mut ids: Vec<u32> = grid.placements().iter().map(|p| p.placement_id).collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2, 3]);
}
