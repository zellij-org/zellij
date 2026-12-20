use super::super::{
    CharacterChunk, FloatingPanesStack, HostKittyState, KittyImageChunk, Output, OutputBuffer,
    SixelImageChunk,
};
use crate::panes::kitty_graphics::parser::{
    DecodedImage, KittyAction, KittyCommandParser, KittyFormat,
};
use crate::panes::kitty_graphics::store::{InternalImageId, KittyImageStore, ScaledImageKey};
use crate::panes::kitty_graphics::KittyHostCapability;
use crate::panes::sixel::{PixelRect, SixelImageStore};
use crate::panes::terminal_character::AnsiCode;
use crate::panes::{LinkHandler, PaneId, Row, TerminalCharacter};
use crate::ClientId;
use base64::engine::general_purpose::STANDARD as BASE64_ENCODER;
use base64::engine::Engine as _;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use zellij_utils::pane_size::{Dimension, PaneGeom, Size, SizeInPixels};

/// Helper to create a simple Output instance for testing
fn create_test_output() -> Output {
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let character_cell_size = Rc::new(RefCell::new(Some(SizeInPixels {
        height: 20,
        width: 10,
    })));
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    Output::new(
        sixel_image_store,
        character_cell_size,
        styled_underlines,
        osc8_hyperlinks,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
    )
}

/// Helper to create a simple CharacterChunk with text
fn create_character_chunk_from_str(text: &str, x: usize, y: usize) -> CharacterChunk {
    let terminal_chars: Vec<TerminalCharacter> =
        text.chars().map(|c| TerminalCharacter::new(c)).collect();
    CharacterChunk::new(terminal_chars, x, y)
}

/// Helper to create test clients
fn create_test_clients(count: usize) -> HashSet<ClientId> {
    (1..=count).map(|i| i as ClientId).collect()
}

/// Helper to create PaneGeom for FloatingPanesStack tests
fn create_pane_geom(x: usize, y: usize, cols: usize, rows: usize) -> PaneGeom {
    PaneGeom {
        x,
        y,
        cols: Dimension::fixed(cols),
        rows: Dimension::fixed(rows),
        stacked: None,
        is_pinned: false,
        logical_position: None,
    }
}

#[test]
fn test_output_new() {
    let output = create_test_output();

    // Verify default state of all fields
    assert!(!output.is_dirty(), "New output should not be dirty");
    assert!(
        !output.has_rendered_assets(),
        "New output should not have rendered assets"
    );
}

#[test]
fn test_add_clients() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(3);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));

    output.add_clients(&client_ids, link_handler, None);

    // Verify that client_character_chunks has entries for all clients
    assert!(!output.is_dirty(), "Should not be dirty until chunks added");
}

#[test]
fn test_is_dirty_with_empty_output() {
    let output = create_test_output();
    assert!(!output.is_dirty(), "Empty output should not be dirty");
}

#[test]
fn test_is_dirty_with_character_chunks() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let chunk = create_character_chunk_from_str("Hi", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    assert!(
        output.is_dirty(),
        "Output should be dirty after adding character chunks"
    );
}

#[test]
fn test_is_dirty_with_pre_vte_instructions() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    output.add_pre_vte_instruction_to_client(1, "\u{1b}[?1049h");

    assert!(
        output.is_dirty(),
        "Output should be dirty after adding pre VTE instructions"
    );
}

#[test]
fn test_is_dirty_with_post_vte_instructions() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    output.add_post_vte_instruction_to_client(1, "\u{1b}[?25h");

    assert!(
        output.is_dirty(),
        "Output should be dirty after adding post VTE instructions"
    );
}

#[test]
fn test_is_dirty_with_sixel_chunks() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let sixel_chunk = SixelImageChunk {
        cell_x: 0,
        cell_y: 0,
        sixel_image_pixel_x: 0,
        sixel_image_pixel_y: 0,
        sixel_image_pixel_width: 100,
        sixel_image_pixel_height: 100,
        sixel_image_id: 1,
    };
    output.add_sixel_image_chunks_to_client(1, vec![sixel_chunk], None);

    assert!(
        output.is_dirty(),
        "Output should be dirty after adding sixel chunks"
    );
}

#[test]
fn test_has_rendered_assets_empty() {
    let output = create_test_output();
    assert!(
        !output.has_rendered_assets(),
        "Empty output should not have rendered assets"
    );
}

#[test]
fn test_has_rendered_assets_only_vte_instructions() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    output.add_pre_vte_instruction_to_client(1, "\u{1b}[?25l");
    output.add_post_vte_instruction_to_client(1, "\u{1b}[?25h");

    assert!(
        !output.has_rendered_assets(),
        "VTE instructions alone should not count as rendered assets"
    );
}

#[test]
fn test_has_rendered_assets_with_character_chunks() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let chunk = create_character_chunk_from_str("Hello", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    assert!(
        output.has_rendered_assets(),
        "Character chunks should count as rendered assets"
    );
}

#[test]
fn test_has_rendered_assets_with_sixel_chunks() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let sixel_chunk = SixelImageChunk {
        cell_x: 0,
        cell_y: 0,
        sixel_image_pixel_x: 0,
        sixel_image_pixel_y: 0,
        sixel_image_pixel_width: 100,
        sixel_image_pixel_height: 100,
        sixel_image_id: 1,
    };
    output.add_sixel_image_chunks_to_client(1, vec![sixel_chunk], None);

    assert!(
        output.has_rendered_assets(),
        "Sixel chunks should count as rendered assets"
    );
}

#[test]
fn test_serialize_empty() {
    let mut output = create_test_output();
    let result = output.serialize().unwrap();
    assert!(
        result.is_empty(),
        "Serializing empty output should return empty HashMap"
    );
}

#[test]
fn test_serialize_single_client_simple_text() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let chunk = create_character_chunk_from_str("Hello", 5, 10);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    let result = output.serialize().unwrap();
    assert_eq!(result.len(), 1, "Should have one client in result");

    let client_output = result.get(&1).unwrap().ansi();
    // Verify contains goto instruction (y+1, x+1 for 1-indexed VTE)
    assert!(
        client_output.contains("\u{1b}[11;6H"),
        "Should contain goto instruction for position (5, 10)"
    );
    // Verify contains reset styles
    assert!(
        client_output.contains("\u{1b}[m"),
        "Should contain reset styles"
    );
    // Verify contains the text
    assert!(client_output.contains("Hello"), "Should contain the text");
}

#[test]
fn test_serialize_multiple_clients() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(2);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let chunk1 = create_character_chunk_from_str("Hello", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk1], None)
        .unwrap();

    let chunk2 = create_character_chunk_from_str("World", 10, 10);
    output
        .add_character_chunks_to_client(2, vec![chunk2], None)
        .unwrap();

    let result = output.serialize().unwrap();
    assert_eq!(result.len(), 2, "Should have two clients in result");

    let client1_output = result.get(&1).unwrap().ansi();
    assert!(
        client1_output.contains("Hello"),
        "Client 1 should contain 'Hello'"
    );

    let client2_output = result.get(&2).unwrap().ansi();
    assert!(
        client2_output.contains("World"),
        "Client 2 should contain 'World'"
    );
}

#[test]
fn test_serialize_with_pre_and_post_vte_instructions() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    output.add_pre_vte_instruction_to_client(1, "\u{1b}[?1049h");
    let chunk = create_character_chunk_from_str("Test", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();
    output.add_post_vte_instruction_to_client(1, "\u{1b}[?25h");

    let result = output.serialize().unwrap();
    let client_output = result.get(&1).unwrap().ansi();

    // Verify correct ordering
    let pre_vte_pos = client_output.find("\u{1b}[?1049h").unwrap();
    let text_pos = client_output.find("Test").unwrap();
    let post_vte_pos = client_output.find("\u{1b}[?25h").unwrap();

    assert!(
        pre_vte_pos < text_pos && text_pos < post_vte_pos,
        "Instructions should be in correct order: pre, content, post"
    );
}

#[test]
fn test_serialize_drains_state() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let chunk = create_character_chunk_from_str("Hello", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    assert!(output.is_dirty(), "Output should be dirty before serialize");

    let result1 = output.serialize().unwrap();
    assert_eq!(result1.len(), 1, "First serialize should return data");

    assert!(
        !output.is_dirty(),
        "Output should not be dirty after serialize"
    );

    let result2 = output.serialize().unwrap();
    assert!(
        result2.is_empty(),
        "Second serialize should return empty HashMap"
    );
}

#[test]
fn test_serialize_with_size_no_constraints() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let chunk = create_character_chunk_from_str("Hello", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    let result = output.serialize_with_size(None, None).unwrap();
    assert_eq!(result.len(), 1, "Should have one client in result");

    let client_output = result.get(&1).unwrap();
    assert!(client_output.contains("Hello"), "Should contain the text");
}

#[test]
fn test_serialize_with_size_crops_chunks_below_visible_area() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let max_size = Some(Size { rows: 10, cols: 80 });

    // Add chunk below visible area (should be cropped)
    let chunk_below = create_character_chunk_from_str("Hidden", 0, 15);
    output
        .add_character_chunks_to_client(1, vec![chunk_below], None)
        .unwrap();

    // Add chunk within visible area (should be included)
    let chunk_visible = create_character_chunk_from_str("Visible", 0, 5);
    output
        .add_character_chunks_to_client(1, vec![chunk_visible], None)
        .unwrap();

    let result = output.serialize_with_size(max_size, None).unwrap();
    let client_output = result.get(&1).unwrap();

    assert!(
        client_output.contains("Visible"),
        "Should contain visible chunk"
    );
    assert!(
        !client_output.contains("Hidden"),
        "Should not contain chunk below visible area"
    );
}

#[test]
fn test_serialize_with_size_crops_chunks_outside_cols() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let max_size = Some(Size { rows: 10, cols: 20 });

    // Add chunk outside visible columns (should be cropped)
    let chunk_outside = create_character_chunk_from_str("Hidden", 25, 5);
    output
        .add_character_chunks_to_client(1, vec![chunk_outside], None)
        .unwrap();

    // Add chunk within visible area
    let chunk_visible = create_character_chunk_from_str("Visible", 5, 5);
    output
        .add_character_chunks_to_client(1, vec![chunk_visible], None)
        .unwrap();

    let result = output.serialize_with_size(max_size, None).unwrap();
    let client_output = result.get(&1).unwrap();

    assert!(
        client_output.contains("Visible"),
        "Should contain visible chunk"
    );
    assert!(
        !client_output.contains("Hidden"),
        "Should not contain chunk outside visible columns"
    );
}

#[test]
fn test_serialize_with_size_crops_characters_within_chunk() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let max_size = Some(Size { rows: 10, cols: 20 });

    // Add chunk that starts at x=15 and would extend to x=25 (10 chars)
    let chunk = create_character_chunk_from_str("1234567890", 15, 5);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    let result = output.serialize_with_size(max_size, None).unwrap();
    let client_output = result.get(&1).unwrap();

    // Should only render first 5 characters (cols 15-19)
    assert!(
        client_output.contains("12345"),
        "Should contain first 5 characters"
    );
    assert!(
        !client_output.contains("67890"),
        "Should not contain characters beyond max_size.cols"
    );
}

#[test]
fn test_serialize_with_size_adds_padding_instructions() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let max_size = Some(Size {
        rows: 30,
        cols: 100,
    });
    let content_size = Some(Size { rows: 20, cols: 80 });

    let chunk = create_character_chunk_from_str("Test", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    let result = output.serialize_with_size(max_size, content_size).unwrap();
    let client_output = result.get(&1).unwrap();

    // Verify padding/clearing instructions are present
    // Should contain clear line instructions: \u{1b}[y;xH\u{1b}[m\u{1b}[K
    assert!(
        client_output.contains("\u{1b}[K"),
        "Should contain clear line instructions"
    );
    // Should contain clear below instruction: \u{1b}[21;1H\u{1b}[m\u{1b}[J
    assert!(
        client_output.contains("\u{1b}[21;1H\u{1b}[m\u{1b}[J"),
        "Should contain clear below instruction at line 21"
    );
}

#[test]
fn test_serialize_with_size_hides_cursor_when_cropped() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let max_size = Some(Size { rows: 10, cols: 20 });

    // Set cursor outside max_size
    output.cursor_is_visible(25, 5, None);

    let chunk = create_character_chunk_from_str("Test", 0, 0);
    output
        .add_character_chunks_to_client(1, vec![chunk], None)
        .unwrap();

    let result = output.serialize_with_size(max_size, None).unwrap();
    let client_output = result.get(&1).unwrap();

    // Verify hide cursor instruction is added
    assert!(
        client_output.contains("\u{1b}[?25l"),
        "Should contain hide cursor instruction when cursor is cropped"
    );
}

fn create_watcher_output(watcher_id: ClientId, watcher_size: Size) -> Output {
    let structured_render_clients = Rc::new(RefCell::new(HashMap::new()));
    {
        let mut clients = structured_render_clients.borrow_mut();
        let state = clients
            .entry(watcher_id)
            .or_insert_with(super::super::StructuredClientState::default);
        state.enabled = true;
        state.reset_viewport(watcher_size);
    }
    Output::new(
        Rc::new(RefCell::new(SixelImageStore::default())),
        Rc::new(RefCell::new(Some(SizeInPixels {
            height: 20,
            width: 10,
        }))),
        true,
        true,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        structured_render_clients,
    )
}

fn watcher_text(frame: &[u8], cols: usize, rows: usize) -> Vec<String> {
    let view = zellij_utils::structured_render::decode(frame).expect("the frame must decode");
    let clusters = view.clusters();
    let mut screen = vec![vec![String::from(" "); cols]; rows];
    for (record, cells) in view.rows() {
        for (offset, cell) in cells.iter().enumerate() {
            screen[record.y as usize][record.x0 as usize + offset] =
                cell.text(&clusters).into_owned();
        }
    }
    screen
        .into_iter()
        .map(|row| row.into_iter().collect())
        .collect()
}

#[test]
fn a_watcher_frame_is_cropped_to_a_watcher_smaller_than_the_screen_it_follows() {
    let followed_id = 1;
    let watcher_id = 2;
    let watcher_size = Size { rows: 10, cols: 20 };
    let mut output = create_watcher_output(watcher_id, watcher_size);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&create_test_clients(1), link_handler, None);

    output
        .add_character_chunks_to_client(
            followed_id,
            vec![
                create_character_chunk_from_str("1234567890", 15, 5),
                create_character_chunk_from_str("below", 0, 15),
                create_character_chunk_from_str("right", 25, 2),
            ],
            None,
        )
        .unwrap();

    let frame = output
        .serialize_watcher_frame(followed_id, watcher_id)
        .unwrap();
    let view = zellij_utils::structured_render::decode(&frame).unwrap();
    assert_eq!(
        (view.header().cols, view.header().rows),
        (20, 10),
        "the frame must carry the watcher's viewport"
    );
    let screen = watcher_text(&frame, watcher_size.cols, watcher_size.rows);
    assert_eq!(
        screen[5], "               12345",
        "a run crossing the watcher's right edge must be truncated at it"
    );
    assert!(
        screen.iter().all(|row| !row.contains("below")),
        "a row below the watcher must not be in the frame"
    );
    assert!(
        screen.iter().all(|row| !row.contains("right")),
        "a run starting past the watcher's right edge must not be in the frame"
    );
}

#[test]
fn a_watcher_frame_leaves_a_larger_watcher_blank_outside_the_screen_it_follows() {
    let followed_id = 1;
    let watcher_id = 2;
    let watcher_size = Size { rows: 4, cols: 12 };
    let mut output = create_watcher_output(watcher_id, watcher_size);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&create_test_clients(1), link_handler, None);

    output
        .add_character_chunks_to_client(
            followed_id,
            vec![create_character_chunk_from_str("hello", 0, 0)],
            None,
        )
        .unwrap();

    let frame = output
        .serialize_watcher_frame(followed_id, watcher_id)
        .unwrap();
    let view = zellij_utils::structured_render::decode(&frame).unwrap();
    assert_eq!(
        (view.header().cols, view.header().rows),
        (12, 4),
        "the frame must carry the watcher's viewport"
    );
    assert!(
        view.header().full_repaint(),
        "the frame that fills a larger watcher must blank everything it does not cover"
    );
    let screen = watcher_text(&frame, watcher_size.cols, watcher_size.rows);
    assert_eq!(screen[0], "hello       ", "the followed content is painted");
    assert!(
        screen[1..].iter().all(|row| row.trim().is_empty()),
        "the rest of the watcher's viewport is blank, got {:?}",
        screen
    );
}

#[test]
fn a_watcher_frame_hides_a_cursor_that_falls_outside_the_watcher() {
    let followed_id = 1;
    let watcher_id = 2;
    let watcher_size = Size { rows: 10, cols: 20 };
    let mut output = create_watcher_output(watcher_id, watcher_size);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&create_test_clients(1), link_handler, None);

    output.set_client_cursor(followed_id, 25, 5, true, "");
    output
        .add_character_chunks_to_client(
            followed_id,
            vec![create_character_chunk_from_str("Test", 0, 0)],
            None,
        )
        .unwrap();

    let frame = output
        .serialize_watcher_frame(followed_id, watcher_id)
        .unwrap();
    let cursor = zellij_utils::structured_render::decode(&frame)
        .unwrap()
        .cursor();
    assert!(
        !cursor.visible,
        "a cursor the watcher cannot show must be hidden rather than clamped"
    );
}

#[test]
fn a_watcher_frame_keeps_a_cursor_the_watcher_can_show() {
    let followed_id = 1;
    let watcher_id = 2;
    let watcher_size = Size { rows: 10, cols: 20 };
    let mut output = create_watcher_output(watcher_id, watcher_size);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&create_test_clients(1), link_handler, None);

    output.set_client_cursor(followed_id, 4, 3, true, "");
    output
        .add_character_chunks_to_client(
            followed_id,
            vec![create_character_chunk_from_str("Test", 0, 0)],
            None,
        )
        .unwrap();

    let frame = output
        .serialize_watcher_frame(followed_id, watcher_id)
        .unwrap();
    let cursor = zellij_utils::structured_render::decode(&frame)
        .unwrap()
        .cursor();
    assert!(cursor.visible, "an in-bounds cursor must stay visible");
    assert_eq!(
        (cursor.x, cursor.y),
        (4, 3),
        "an in-bounds cursor keeps the followed client's position"
    );
}

#[test]
fn a_watcher_is_told_the_links_it_can_see_and_they_are_cropped_with_its_cells() {
    use crate::panes::terminal_character::{RcCharacterStyles, DEFAULT_STYLES};

    let followed_id = 1;
    let watcher_id = 2;
    let watcher_size = Size { rows: 4, cols: 8 };
    let mut output = create_watcher_output(watcher_id, watcher_size);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&create_test_clients(1), link_handler.clone(), None);

    let mut styles = DEFAULT_STYLES;
    styles.link_anchor =
        link_handler
            .borrow_mut()
            .dispatch_osc8(&[b"8", b"id=1", b"https://example.com/watched"]);
    let styles = RcCharacterStyles::from(styles);

    let inside: Vec<TerminalCharacter> = "abcd"
        .chars()
        .map(|character| TerminalCharacter::new_styled(character, styles.clone()))
        .collect();
    let outside: Vec<TerminalCharacter> = "efgh"
        .chars()
        .map(|character| TerminalCharacter::new_styled(character, styles.clone()))
        .collect();
    output
        .add_character_chunks_to_client(
            followed_id,
            vec![
                CharacterChunk::new(inside, 6, 1),
                CharacterChunk::new(outside, 0, 9),
            ],
            None,
        )
        .unwrap();

    let frame = output
        .serialize_watcher_frame(followed_id, watcher_id)
        .unwrap();
    let view = zellij_utils::structured_render::decode(&frame).unwrap();
    let table = view.links().entries;
    assert_eq!(table.len(), 1, "one url, one entry");
    assert_eq!(table[0].uri, "https://example.com/watched");

    let mut ids = vec![vec![0u8; watcher_size.cols]; watcher_size.rows];
    for (record, cells) in view.rows() {
        for (offset, cell) in cells.iter().enumerate() {
            ids[record.y as usize][record.x0 as usize + offset] = cell.link;
        }
    }
    assert_eq!(
        ids[1],
        vec![0, 0, 0, 0, 0, 0, table[0].id, table[0].id],
        "the part of the link the watcher can see keeps its id, the rest is clipped away"
    );
    assert!(
        ids.iter().skip(2).all(|row| row.iter().all(|id| *id == 0)),
        "a row below the watcher must not be in the frame"
    );
}

#[test]
fn test_add_character_chunks_to_multiple_clients() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(3);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let chunk = create_character_chunk_from_str("Test", 0, 0);
    output
        .add_character_chunks_to_multiple_clients(vec![chunk], client_ids.iter().copied(), None)
        .unwrap();

    let result = output.serialize().unwrap();
    assert_eq!(result.len(), 3, "Should have three clients in result");

    for client_id in 1..=3 {
        let client_output = result.get(&client_id).unwrap().ansi();
        assert!(
            client_output.contains("Test"),
            "Client {} should contain the text",
            client_id
        );
    }
}

#[test]
fn test_add_sixel_image_chunks_to_multiple_clients() {
    let mut output = create_test_output();
    let client_ids = create_test_clients(2);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);

    let sixel_chunk = SixelImageChunk {
        cell_x: 0,
        cell_y: 0,
        sixel_image_pixel_x: 0,
        sixel_image_pixel_y: 0,
        sixel_image_pixel_width: 100,
        sixel_image_pixel_height: 100,
        sixel_image_id: 1,
    };

    output.add_sixel_image_chunks_to_multiple_clients(
        vec![sixel_chunk],
        client_ids.iter().copied(),
        None,
    );

    assert!(
        output.has_rendered_assets(),
        "Output should have rendered assets"
    );
}

#[test]
fn test_character_chunk_new() {
    let terminal_chars: Vec<TerminalCharacter> = vec![TerminalCharacter::new('A')];

    let chunk = CharacterChunk::new(terminal_chars, 5, 10);

    assert_eq!(chunk.x, 5, "x should be set correctly");
    assert_eq!(chunk.y, 10, "y should be set correctly");
    assert_eq!(
        chunk.terminal_characters.len(),
        1,
        "Should have one character"
    );
}

#[test]
fn test_character_chunk_width() {
    let chunk = create_character_chunk_from_str("Hello", 0, 0);
    assert_eq!(chunk.width(), 5, "Width should be 5 for 'Hello'");

    // Test with wide characters
    let terminal_chars: Vec<TerminalCharacter> = vec![
        TerminalCharacter::new('a'),
        TerminalCharacter::new('中'),
        TerminalCharacter::new('b'),
    ];
    let chunk_wide = CharacterChunk::new(terminal_chars, 0, 0);
    assert_eq!(
        chunk_wide.width(),
        4,
        "Width should be 4 (1 + 2 + 1) for mixed characters"
    );
}

#[test]
fn test_character_chunk_drain_by_width() {
    let mut chunk = create_character_chunk_from_str("Hello World", 0, 0);
    assert_eq!(chunk.width(), 11, "Initial width should be 11");

    // Drain first 5 characters
    let drained: Vec<TerminalCharacter> = chunk.drain_by_width(5).collect();
    assert_eq!(drained.len(), 5, "Should drain 5 characters");
    assert_eq!(
        chunk.terminal_characters.len(),
        6,
        "Should have 6 characters remaining"
    );

    let drained_text: String = drained.iter().map(|c| c.character).collect();
    assert_eq!(drained_text, "Hello", "Drained part should be 'Hello'");

    let remaining_text: String = chunk
        .terminal_characters
        .iter()
        .map(|c| c.character)
        .collect();
    assert_eq!(
        remaining_text, " World",
        "Remaining part should be ' World'"
    );
}

#[test]
fn test_character_chunk_drain_by_width_with_wide_chars() {
    let terminal_chars: Vec<TerminalCharacter> = vec![
        TerminalCharacter::new('a'),
        TerminalCharacter::new('中'),
        TerminalCharacter::new('b'),
    ];
    let mut chunk = CharacterChunk::new(terminal_chars, 0, 0);

    // Drain 2 characters - this cuts in the middle of wide char
    let drained: Vec<TerminalCharacter> = chunk.drain_by_width(2).collect();

    // Should have padding with EMPTY_TERMINAL_CHARACTER
    assert!(
        drained.len() >= 2,
        "Drained part should have at least 2 characters"
    );
}

#[test]
fn test_character_chunk_retain_by_width() {
    let mut chunk = create_character_chunk_from_str("Hello World", 0, 0);

    // Retain only first 5 characters
    chunk.retain_by_width(5);

    assert_eq!(
        chunk.terminal_characters.len(),
        5,
        "Should have 5 characters"
    );
    let text: String = chunk
        .terminal_characters
        .iter()
        .map(|c| c.character)
        .collect();
    assert_eq!(text, "Hello", "Should retain 'Hello'");
}

#[test]
fn test_character_chunk_cut_middle_out() {
    let mut chunk = create_character_chunk_from_str("Hello World", 0, 0);

    // Cut middle (characters 5-8)
    let (left, right) = chunk.cut_middle_out(5, 8).unwrap();

    let left_text: String = left.iter().map(|c| c.character).collect();
    assert_eq!(left_text, "Hello", "Left chunk should be 'Hello'");

    let right_text: String = right.iter().map(|c| c.character).collect();
    assert_eq!(right_text, "rld", "Right chunk should be 'rld'");
}

#[test]
fn test_visible_character_chunks_no_panes() {
    let stack = FloatingPanesStack { layers: vec![] };
    let chunks = vec![create_character_chunk_from_str("Test", 0, 0)];

    let visible = stack.visible_character_chunks(chunks, None).unwrap();

    assert_eq!(visible.len(), 1, "All chunks should be visible");
}

#[test]
fn test_visible_character_chunks_completely_covered() {
    let pane_geom = create_pane_geom(0, 0, 10, 10);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    // Chunk completely within pane bounds
    let chunks = vec![create_character_chunk_from_str("Test", 5, 5)];

    let visible = stack.visible_character_chunks(chunks, Some(0)).unwrap();

    assert_eq!(
        visible.len(),
        0,
        "Completely covered chunk should not be visible"
    );
}

#[test]
fn test_visible_character_chunks_partially_covered_left() {
    let pane_geom = create_pane_geom(0, 5, 10, 1);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    // Chunk that spans x=5-15, pane covers x=0-9
    let chunks = vec![create_character_chunk_from_str("HelloWorld", 5, 5)];

    let visible = stack.visible_character_chunks(chunks, Some(0)).unwrap();

    // Should retain the right part
    assert!(visible.len() > 0, "Should have visible chunks");
    if !visible.is_empty() {
        assert!(
            visible[0].x >= 10,
            "Visible chunk should start after pane edge"
        );
    }
}

#[test]
fn test_visible_character_chunks_partially_covered_right() {
    let pane_geom = create_pane_geom(10, 5, 10, 1);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    // Chunk that spans x=5-15, pane covers x=10-19
    let chunks = vec![create_character_chunk_from_str("HelloWorld", 5, 5)];

    let visible = stack.visible_character_chunks(chunks, Some(0)).unwrap();

    // Should retain the left part
    assert!(visible.len() > 0, "Should have visible chunks");
    if !visible.is_empty() {
        assert_eq!(visible[0].x, 5, "Visible chunk should start at original x");
        assert!(
            visible[0].width() < 10,
            "Visible chunk should be shorter than original"
        );
    }
}

#[test]
fn test_visible_character_chunks_middle_covered() {
    let pane_geom = create_pane_geom(5, 5, 3, 1);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    // Chunk spans x=0-10, pane covers x=5-7
    let chunks = vec![create_character_chunk_from_str("0123456789", 0, 5)];

    let visible = stack.visible_character_chunks(chunks, Some(0)).unwrap();

    // Should return two chunks (left and right parts)
    assert!(
        visible.len() >= 1,
        "Should have at least one visible chunk when middle is covered"
    );
}

#[test]
fn test_cursor_is_visible_with_floating_panes() {
    let pane_geom = create_pane_geom(5, 5, 10, 10);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    // Cursor inside pane bounds
    assert!(
        !stack.cursor_is_visible(7, 7, None),
        "Cursor should not be visible when covered by pane"
    );

    // Cursor outside pane bounds
    assert!(
        stack.cursor_is_visible(20, 20, None),
        "Cursor should be visible when not covered by pane"
    );
}

#[test]
fn test_cursor_visibility_with_z_index_bottom_layer() {
    // Two overlapping panes: bottom at (5,5) and top at (5,5)
    let bottom_pane = create_pane_geom(5, 5, 10, 10);
    let top_pane = create_pane_geom(5, 5, 10, 10);

    let stack = FloatingPanesStack {
        layers: vec![bottom_pane, top_pane],
    };

    // Cursor at position (7,7) in the bottom layer (z-index 0)
    // Should be hidden because there's a pane above it (z-index 1) at the same position
    assert!(
        !stack.cursor_is_visible(7, 7, Some(0)),
        "Cursor in bottom layer should be hidden by pane above it"
    );
}

#[test]
fn test_cursor_visibility_with_z_index_top_layer() {
    // Two overlapping panes: bottom at (5,5) and top at (5,5)
    let bottom_pane = create_pane_geom(5, 5, 10, 10);
    let top_pane = create_pane_geom(5, 5, 10, 10);

    let stack = FloatingPanesStack {
        layers: vec![bottom_pane, top_pane],
    };

    // Cursor at position (7,7) in the top layer (z-index 1)
    // Should be visible even though there's a pane below it at the same position
    assert!(
        stack.cursor_is_visible(7, 7, Some(1)),
        "Cursor in top layer should be visible (not affected by panes below)"
    );
}

#[test]
fn test_cursor_visibility_with_multiple_layers() {
    // Three panes stacked vertically with different layers
    // Layer 0 (bottom): pane at (5,5)
    // Layer 1 (middle): pane at (10,10)
    // Layer 2 (top): pane at (5,5) - overlaps with layer 0
    let layer0_pane = create_pane_geom(5, 5, 10, 10);
    let layer1_pane = create_pane_geom(10, 10, 10, 10);
    let layer2_pane = create_pane_geom(5, 5, 10, 10);

    let stack = FloatingPanesStack {
        layers: vec![layer0_pane, layer1_pane, layer2_pane],
    };

    // Cursor at (7,7) in layer 0 - should be hidden by layer 2
    assert!(
        !stack.cursor_is_visible(7, 7, Some(0)),
        "Cursor in layer 0 should be hidden by layer 2 above it"
    );

    // Cursor at (16,16) in layer 1 - should be visible (layer 2 doesn't cover this position)
    // Layer 1 is at (10,10) size 10x10, so covers (10,10) to (19,19)
    // Layer 2 is at (5,5) size 10x10, so covers (5,5) to (14,14)
    // Position (16,16) is inside layer 1 but outside layer 2
    assert!(
        stack.cursor_is_visible(16, 16, Some(1)),
        "Cursor in layer 1 should be visible when not covered by layers above"
    );

    // Cursor at (7,7) in layer 2 - should be visible (no layers above)
    assert!(
        stack.cursor_is_visible(7, 7, Some(2)),
        "Cursor in top layer should always be visible"
    );
}

#[test]
fn test_cursor_visibility_pinned_pane_over_floating() {
    // Simulates a floating pane (z-index 0) with a pinned pane (z-index 1) on top
    // Both panes overlap at the same position
    let floating_pane = create_pane_geom(10, 10, 20, 20);
    let mut pinned_pane = create_pane_geom(10, 10, 20, 20);
    pinned_pane.is_pinned = true;

    let stack = FloatingPanesStack {
        layers: vec![floating_pane, pinned_pane],
    };

    // Cursor in the floating pane (z-index 0) at position covered by pinned pane
    assert!(
        !stack.cursor_is_visible(15, 15, Some(0)),
        "Cursor in floating pane should be hidden when covered by pinned pane above"
    );

    // Cursor in the pinned pane (z-index 1) at the same position
    assert!(
        stack.cursor_is_visible(15, 15, Some(1)),
        "Cursor in pinned pane should be visible"
    );
}

#[test]
fn test_cursor_visibility_partial_overlap() {
    // Two panes with partial overlap
    // Layer 0: pane at (0, 0) size 10x10
    // Layer 1: pane at (5, 5) size 10x10 (overlaps bottom-right of layer 0)
    let layer0_pane = create_pane_geom(0, 0, 10, 10);
    let layer1_pane = create_pane_geom(5, 5, 10, 10);

    let stack = FloatingPanesStack {
        layers: vec![layer0_pane, layer1_pane],
    };

    // Cursor at (2,2) in layer 0 - not covered by layer 1, should be visible
    assert!(
        stack.cursor_is_visible(2, 2, Some(0)),
        "Cursor in non-overlapping area should be visible"
    );

    // Cursor at (7,7) in layer 0 - covered by layer 1, should be hidden
    assert!(
        !stack.cursor_is_visible(7, 7, Some(0)),
        "Cursor in overlapping area should be hidden by pane above"
    );

    // Cursor at (7,7) in layer 1 - should be visible (top layer)
    assert!(
        stack.cursor_is_visible(7, 7, Some(1)),
        "Cursor in top layer should be visible in overlapping area"
    );
}

#[test]
fn test_output_buffer_update_line() {
    let mut buffer = OutputBuffer::default();
    buffer.clear(); // Clear the initial "update all lines" state

    buffer.update_line(5);

    assert!(
        buffer.changed_lines.contains(&5),
        "Changed lines should contain line 5"
    );
}

#[test]
fn test_output_buffer_update_all_lines() {
    let mut buffer = OutputBuffer::default();

    assert!(
        buffer.should_update_all_lines,
        "Should update all lines by default"
    );

    buffer.clear();
    assert!(
        !buffer.should_update_all_lines,
        "Should not update all lines after clear"
    );

    buffer.update_all_lines();
    assert!(
        buffer.should_update_all_lines,
        "Should update all lines after update_all_lines"
    );
}

#[test]
fn test_output_buffer_serialize() {
    let buffer = OutputBuffer::default();

    // Create a simple viewport with Row data
    let mut columns = Vec::new();
    columns.push(TerminalCharacter::new('A'));
    let row = Row::from_columns(columns);
    let viewport = vec![row];

    let result = buffer.serialize(&viewport, true, None).unwrap();

    // Should contain the character and newlines/carriage returns
    assert!(result.contains('A'), "Serialized output should contain 'A'");
    assert!(
        result.contains("\n\r"),
        "Serialized output should contain newlines"
    );
}

#[test]
fn test_output_buffer_changed_chunks_in_viewport_when_all_dirty() {
    let buffer = OutputBuffer::default();

    let mut columns = Vec::new();
    columns.push(TerminalCharacter::new('A'));
    let row = Row::from_columns(columns);
    let viewport = vec![row];

    let chunks = buffer.changed_chunks_in_viewport(&viewport, 10, 1, 0, 0, None);

    assert_eq!(
        chunks.len(),
        1,
        "Should return all lines when should_update_all_lines is true"
    );
}

#[test]
fn test_output_buffer_changed_chunks_in_viewport_partial() {
    let mut buffer = OutputBuffer::default();
    buffer.clear();

    // Mark only specific lines as changed
    buffer.update_line(2);
    buffer.update_line(5);
    buffer.update_line(7);

    let rows: Vec<Row> = (0..10)
        .map(|_| {
            let mut columns = Vec::new();
            columns.push(TerminalCharacter::new('A'));
            Row::from_columns(columns)
        })
        .collect();

    let chunks = buffer.changed_chunks_in_viewport(&rows, 10, 10, 0, 0, None);

    assert_eq!(chunks.len(), 3, "Should return only changed lines");
    assert_eq!(chunks[0].y, 2, "First chunk should be at line 2");
    assert_eq!(chunks[1].y, 5, "Second chunk should be at line 5");
    assert_eq!(chunks[2].y, 7, "Third chunk should be at line 7");
}

#[test]
fn test_pane_defaults_preserved_when_middle_covered() {
    let pane_geom = create_pane_geom(5, 5, 3, 1);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    let pane_bg = Some(AnsiCode::RgbCode((0, 26, 58)));
    let pane_fg = Some(AnsiCode::RgbCode((0, 224, 0)));

    let mut chunk = create_character_chunk_from_str("0123456789", 0, 5);
    chunk.pane_default_bg = pane_bg;
    chunk.pane_default_fg = pane_fg;

    let visible = stack
        .visible_character_chunks(vec![chunk], Some(0))
        .unwrap();

    assert_eq!(visible.len(), 2, "Middle split should produce two chunks");
    for (i, chunk) in visible.iter().enumerate() {
        assert_eq!(
            chunk.pane_default_bg, pane_bg,
            "Chunk {i} should preserve pane_default_bg"
        );
        assert_eq!(
            chunk.pane_default_fg, pane_fg,
            "Chunk {i} should preserve pane_default_fg"
        );
    }
}

#[test]
fn test_pane_defaults_preserved_when_left_covered() {
    let pane_geom = create_pane_geom(0, 5, 5, 1);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    let pane_bg = Some(AnsiCode::RgbCode((0, 26, 58)));

    let mut chunk = create_character_chunk_from_str("0123456789", 0, 5);
    chunk.pane_default_bg = pane_bg;

    let visible = stack
        .visible_character_chunks(vec![chunk], Some(0))
        .unwrap();

    assert_eq!(visible.len(), 1, "Left-covered should produce one chunk");
    assert_eq!(
        visible[0].pane_default_bg, pane_bg,
        "Remaining chunk should preserve pane_default_bg"
    );
}

#[test]
fn test_pane_defaults_preserved_when_right_covered() {
    let pane_geom = create_pane_geom(5, 5, 10, 1);
    let stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };

    let pane_bg = Some(AnsiCode::RgbCode((0, 26, 58)));

    let mut chunk = create_character_chunk_from_str("0123456789", 0, 5);
    chunk.pane_default_bg = pane_bg;

    let visible = stack
        .visible_character_chunks(vec![chunk], Some(0))
        .unwrap();

    assert_eq!(visible.len(), 1, "Right-covered should produce one chunk");
    assert_eq!(
        visible[0].pane_default_bg, pane_bg,
        "Remaining chunk should preserve pane_default_bg"
    );
}

type KittyTestParts = (
    Rc<RefCell<KittyImageStore>>,
    Rc<RefCell<HashMap<ClientId, KittyHostCapability>>>,
    Rc<RefCell<HashMap<ClientId, HostKittyState>>>,
    Rc<RefCell<HashMap<ClientId, bool>>>,
);

fn create_test_kitty_parts() -> KittyTestParts {
    let kitty_image_store = Rc::new(RefCell::new(KittyImageStore::default()));
    let capabilities = Rc::new(RefCell::new(HashMap::new()));
    capabilities.borrow_mut().insert(
        1,
        KittyHostCapability {
            graphics: true,
            zlib: true,
        },
    );
    let host_state = Rc::new(RefCell::new(HashMap::new()));
    (
        kitty_image_store,
        capabilities,
        host_state,
        Rc::new(RefCell::new(HashMap::new())),
    )
}

fn create_test_kitty_parts_with_local_media() -> KittyTestParts {
    let parts = create_test_kitty_parts();
    parts.3.borrow_mut().insert(1, true);
    parts
}

fn create_test_kitty_output(parts: &KittyTestParts) -> Output {
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let character_cell_size = Rc::new(RefCell::new(Some(SizeInPixels {
        height: 20,
        width: 10,
    })));
    Output::new(
        sixel_image_store,
        character_cell_size,
        true,
        true,
        parts.0.clone(),
        parts.1.clone(),
        parts.3.clone(),
        parts.2.clone(),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
    )
}

fn store_test_kitty_image(
    kitty_image_store: &Rc<RefCell<KittyImageStore>>,
    width: u32,
    height: u32,
) -> InternalImageId {
    kitty_image_store
        .borrow_mut()
        .store_image(DecodedImage {
            bytes: vec![255u8; (width * height * 4) as usize],
            width,
            height,
            format: KittyFormat::Rgba32,
        })
        .unwrap()
}

fn store_test_kitty_image_with_bytes(
    kitty_image_store: &Rc<RefCell<KittyImageStore>>,
    width: u32,
    height: u32,
    bytes: Vec<u8>,
) -> InternalImageId {
    kitty_image_store
        .borrow_mut()
        .store_image(DecodedImage {
            bytes,
            width,
            height,
            format: KittyFormat::Rgba32,
        })
        .unwrap()
}

fn kitty_transmit_control_and_payload(output: &str) -> (String, String) {
    let mut control = String::new();
    let mut payload = String::new();
    let mut search_start = 0;
    while let Some(position) = output[search_start..].find("\u{1b}_G") {
        let start = search_start + position + 3;
        let end = start + output[start..].find("\u{1b}\\").unwrap();
        let (apc_control, apc_payload) = output[start..end]
            .split_once(';')
            .unwrap_or((&output[start..end], ""));
        if apc_control.starts_with("a=t,") {
            control = apc_control.to_owned();
            payload.push_str(apc_payload);
        } else if apc_control.starts_with("q=2,m=") {
            payload.push_str(apc_payload);
        }
        search_start = end + 2;
    }
    (control, payload)
}

fn inflate_kitty_transmit_payload(payload_b64: &str) -> Vec<u8> {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use std::io::Read;
    let compressed = STANDARD.decode(payload_b64).unwrap();
    let mut inflated = Vec::new();
    flate2::read::ZlibDecoder::new(&compressed[..])
        .read_to_end(&mut inflated)
        .unwrap();
    inflated
}

fn kitty_chunk(
    internal_image_id: InternalImageId,
    placement_uid: u64,
    cell_x: usize,
    cell_y: usize,
) -> KittyImageChunk {
    KittyImageChunk {
        cell_x,
        cell_y,
        internal_image_id,
        source_px_x: 0,
        source_px_y: 0,
        source_px_width: 30,
        source_px_height: 40,
        cell_offset_x: 0,
        cell_offset_y: 0,
        z_index: 0,
        scaled_image: None,
        placement_uid,
    }
}

fn run_kitty_frame(
    parts: &KittyTestParts,
    chunks: Vec<KittyImageChunk>,
    floating_panes_stack: Option<FloatingPanesStack>,
) -> String {
    let mut output = create_test_kitty_output(parts);
    let client_ids: HashSet<ClientId> = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, floating_panes_stack);
    output.add_kitty_image_chunks_to_client(1, PaneId::Terminal(1), chunks, None);
    output
        .serialize()
        .unwrap()
        .remove(&1)
        .map(|payload| payload.ansi().to_owned())
        .unwrap_or_default()
}

fn run_kitty_frame_for_panes(
    parts: &KittyTestParts,
    chunks_by_pane: Vec<(PaneId, Vec<KittyImageChunk>)>,
    visible_panes: HashSet<PaneId>,
) -> String {
    let mut output = create_test_kitty_output(parts);
    let client_ids: HashSet<ClientId> = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);
    output.set_kitty_visible_panes(1, visible_panes);
    for (pane_id, chunks) in chunks_by_pane {
        output.add_kitty_image_chunks_to_client(1, pane_id, chunks, None);
    }
    output
        .serialize()
        .unwrap()
        .remove(&1)
        .map(|payload| payload.ansi().to_owned())
        .unwrap_or_default()
}

fn run_kitty_frame_with_host_clear(parts: &KittyTestParts, chunks: Vec<KittyImageChunk>) -> String {
    let mut output = create_test_kitty_output(parts);
    let client_ids: HashSet<ClientId> = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);
    output.add_pre_vte_instruction_to_client(1, "\u{1b}[m\u{1b}[2J");
    output.mark_host_display_cleared_for_clients(std::iter::once(1));
    output.add_kitty_image_chunks_to_client(1, PaneId::Terminal(1), chunks, None);
    output
        .serialize()
        .unwrap()
        .remove(&1)
        .map(|payload| payload.ansi().to_owned())
        .unwrap_or_default()
}

fn run_kitty_frame_with_unmarked_clear_string(
    parts: &KittyTestParts,
    chunks: Vec<KittyImageChunk>,
) -> String {
    let mut output = create_test_kitty_output(parts);
    let client_ids: HashSet<ClientId> = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);
    output.add_pre_vte_instruction_to_client(1, "\u{1b}[m\u{1b}[2J");
    output.add_kitty_image_chunks_to_client(1, PaneId::Terminal(1), chunks, None);
    output
        .serialize()
        .unwrap()
        .remove(&1)
        .map(|payload| payload.ansi().to_owned())
        .unwrap_or_default()
}

fn parse_kitty_placement_crops(output: &str) -> Vec<(usize, usize, usize, usize, usize, usize)> {
    let marker = "\u{1b}_Ga=p,q=2,";
    let mut crops = vec![];
    let mut search_start = 0;
    while let Some(position) = output[search_start..].find(marker) {
        let absolute_position = search_start + position;
        let after = &output[absolute_position + marker.len()..];
        let end = after.find("\u{1b}\\").unwrap();
        let mut params: HashMap<&str, &str> = HashMap::new();
        for key_value in after[..end].split(',') {
            let mut parts = key_value.splitn(2, '=');
            let key = parts.next().unwrap();
            let value = parts.next().unwrap_or("");
            params.insert(key, value);
        }
        let before = output[..absolute_position]
            .strip_suffix("\u{1b}[m")
            .unwrap();
        let goto_start = before.rfind("\u{1b}[").unwrap();
        let coordinates = &before[goto_start + 2..before.len() - 1];
        let mut coordinate_parts = coordinates.split(';');
        let row: usize = coordinate_parts.next().unwrap().parse().unwrap();
        let column: usize = coordinate_parts.next().unwrap().parse().unwrap();
        crops.push((
            column - 1,
            row - 1,
            params["x"].parse().unwrap(),
            params["y"].parse().unwrap(),
            params["w"].parse().unwrap(),
            params["h"].parse().unwrap(),
        ));
        search_start = absolute_position + marker.len();
    }
    crops
}

#[test]
fn kitty_transmit_only_once_across_frames() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let frame_a = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    let frame_b = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    let combined = format!("{}{}", frame_a, frame_b);
    assert_eq!(combined.matches("\u{1b}_Ga=t").count(), 1);
    assert!(!frame_b.contains("\u{1b}_G"));
}

fn kitty_media_reference(frame: &str) -> (char, PathBuf, usize) {
    let start = frame
        .find("\u{1b}_Ga=t,q=2,f=32,t=")
        .expect("no transmission");
    let end = frame[start..].find("\u{1b}\\").unwrap() + start;
    let command = &frame[start + 3..end];
    let (control, payload) = command.split_once(';').unwrap();
    let mut medium = ' ';
    let mut size = 0usize;
    for pair in control.split(',') {
        match pair.split_once('=') {
            Some(("t", value)) => medium = value.chars().next().unwrap(),
            Some(("S", value)) => size = value.parse().unwrap(),
            _ => {},
        }
    }
    let name = String::from_utf8(BASE64_ENCODER.decode(payload).unwrap()).unwrap();
    let path = match medium {
        's' => Path::new("/dev/shm").join(name.trim_start_matches('/')),
        _ => PathBuf::from(name),
    };
    (medium, path, size)
}

#[test]
fn kitty_local_media_writes_the_pixels_to_a_file_the_client_can_read() {
    let parts = create_test_kitty_parts_with_local_media();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let frame = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);

    assert!(!frame.contains("t=d"), "{}", frame);
    assert!(!frame.contains("m=1"), "local media is never chunked");
    let (medium, path, size) = kitty_media_reference(&frame);
    assert!(
        medium == 's' || medium == 't',
        "unexpected medium {}",
        medium
    );
    assert!(
        path.to_string_lossy().contains("tty-graphics-protocol"),
        "a client is only allowed to delete a {:?} file",
        path
    );
    assert_eq!(size, 30 * 40 * 4);

    let written = std::fs::read(&path).expect("the media file is missing");
    assert_eq!(written.len(), size);
    assert!(written.iter().all(|byte| *byte == 255));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn kitty_local_media_carries_the_scaled_variant_when_the_chunk_names_one() {
    let parts = create_test_kitty_parts_with_local_media();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let key = ScaledImageKey {
        source: PixelRect {
            x: 0,
            y: 0,
            width: 30,
            height: 40,
        },
        size: (20, 30),
    };
    parts
        .0
        .borrow_mut()
        .add_scaled_variant(internal, key, vec![7u8; 20 * 30 * 4]);
    let mut chunk = kitty_chunk(internal, 1, 0, 0);
    chunk.scaled_image = Some(key);

    let frame = run_kitty_frame(&parts, vec![chunk], None);
    let (_, path, size) = kitty_media_reference(&frame);
    assert_eq!(size, 20 * 30 * 4);
    let written = std::fs::read(&path).expect("the media file is missing");
    assert!(
        written.iter().all(|byte| *byte == 7),
        "the full-size raster was written instead of the variant"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn kitty_local_media_files_of_a_departed_client_are_reaped() {
    let parts = create_test_kitty_parts_with_local_media();
    let internal = store_test_kitty_image(&parts.0, 4, 4);
    let frame = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    let (_, path, _) = kitty_media_reference(&frame);
    assert!(path.exists());

    parts.2.borrow_mut().get_mut(&1).unwrap().release_media();
    assert!(!path.exists(), "{:?} outlived the client", path);
}

#[test]
fn kitty_local_media_is_reaped_when_the_image_leaves_the_store() {
    let parts = create_test_kitty_parts_with_local_media();
    let internal = store_test_kitty_image(&parts.0, 4, 4);
    let frame = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    let (_, path, _) = kitty_media_reference(&frame);
    assert!(path.exists());

    parts.0.borrow_mut().free(internal);
    let frame = run_kitty_frame(&parts, vec![], None);
    assert!(
        frame.contains("\u{1b}_Ga=d,q=2,d=I,"),
        "the host must be told the image is gone, got {:?}",
        frame
    );
    assert!(!path.exists(), "{:?} outlived the image it carried", path);
}

#[test]
fn kitty_local_media_is_reaped_when_the_host_display_is_cleared() {
    let parts = create_test_kitty_parts_with_local_media();
    let internal = store_test_kitty_image(&parts.0, 4, 4);
    let frame = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    let (_, path, _) = kitty_media_reference(&frame);
    assert!(path.exists());

    run_kitty_frame_with_host_clear(&parts, vec![kitty_chunk(internal, 1, 0, 0)]);
    assert!(
        !path.exists(),
        "{:?} outlived the display it was written for",
        path
    );
}

#[test]
fn a_client_without_local_media_still_gets_base64() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 4, 4);
    let frame = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    assert!(frame.contains("\u{1b}_Ga=t,q=2,f=32,o=z,t=d,"), "{}", frame);
}

#[test]
fn kitty_transmit_payload_is_zlib_compressed_rgba() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let output = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    let (control, payload) = kitty_transmit_control_and_payload(&output);
    assert!(control.starts_with("a=t,q=2,f=32,o=z,t=d,i=2000000000,s=30,v=40,m="));
    assert!(payload.len() < 30 * 40 * 4);
    assert_eq!(
        inflate_kitty_transmit_payload(&payload),
        vec![255u8; 30 * 40 * 4]
    );
}

fn decode_kitty_transmit_payload(payload_b64: &str) -> Vec<u8> {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    STANDARD.decode(payload_b64).unwrap()
}

#[test]
fn kitty_transmit_payload_is_raw_rgba_when_host_lacks_zlib() {
    let parts = create_test_kitty_parts();
    parts.1.borrow_mut().insert(
        1,
        KittyHostCapability {
            graphics: true,
            zlib: false,
        },
    );
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let output = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    let (control, payload) = kitty_transmit_control_and_payload(&output);
    assert!(control.starts_with("a=t,q=2,f=32,t=d,i=2000000000,s=30,v=40,m="));
    assert!(!output.contains("o=z"));
    assert_eq!(
        decode_kitty_transmit_payload(&payload),
        vec![255u8; 30 * 40 * 4]
    );
}

#[test]
fn kitty_transmit_compression_follows_each_client_capability() {
    let parts = create_test_kitty_parts();
    parts.1.borrow_mut().insert(
        2,
        KittyHostCapability {
            graphics: true,
            zlib: false,
        },
    );
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let mut output = create_test_kitty_output(&parts);
    let client_ids: HashSet<ClientId> = create_test_clients(2);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);
    for client_id in [1, 2] {
        output.add_kitty_image_chunks_to_client(
            client_id,
            PaneId::Terminal(1),
            vec![kitty_chunk(internal, 1, 0, 0)],
            None,
        );
    }
    let mut frames = output.serialize().unwrap();
    let compressed_frame = frames.remove(&1).unwrap();
    let raw_frame = frames.remove(&2).unwrap();

    let (compressed_control, compressed_payload) =
        kitty_transmit_control_and_payload(compressed_frame.ansi());
    assert!(compressed_control.starts_with("a=t,q=2,f=32,o=z,t=d,"));
    assert_eq!(
        inflate_kitty_transmit_payload(&compressed_payload),
        vec![255u8; 30 * 40 * 4]
    );

    let (raw_control, raw_payload) = kitty_transmit_control_and_payload(raw_frame.ansi());
    assert!(raw_control.starts_with("a=t,q=2,f=32,t=d,"));
    assert_eq!(
        decode_kitty_transmit_payload(&raw_payload),
        vec![255u8; 30 * 40 * 4]
    );
}

#[test]
fn kitty_transmit_chunks_incompressible_payload() {
    let parts = create_test_kitty_parts();
    let mut state: u32 = 0x9e37_79b9;
    let rgba: Vec<u8> = (0..64 * 64 * 4)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect();
    let internal = store_test_kitty_image_with_bytes(&parts.0, 64, 64, rgba.clone());
    let mut chunk = kitty_chunk(internal, 1, 0, 0);
    chunk.source_px_width = 64;
    chunk.source_px_height = 64;
    let output = run_kitty_frame(&parts, vec![chunk], None);
    assert!(output.contains("\u{1b}_Ga=t,q=2,f=32,o=z,t=d,i=2000000000,s=64,v=64,m=1;"));
    assert!(output.contains("\u{1b}_Gq=2,m=1;"));
    assert!(output.contains("\u{1b}_Gq=2,m=0;"));
    let (_, payload) = kitty_transmit_control_and_payload(&output);
    assert_eq!(inflate_kitty_transmit_payload(&payload), rgba);
}

#[test]
fn kitty_placement_bytes_with_negative_z() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let mut chunk = kitty_chunk(internal, 1, 5, 3);
    chunk.z_index = -1;
    let output = run_kitty_frame(&parts, vec![chunk], None);
    assert!(output.contains("\u{1b}_Ga=t,q=2,f=32,o=z,t=d,i=2000000000,s=30,v=40,m=0;"));
    let placement = "\u{1b}[4;6H\u{1b}[m\u{1b}_Ga=p,q=2,i=2000000000,p=1,x=0,y=0,w=30,h=40,X=0,Y=0,z=-1,C=1\u{1b}\\";
    assert!(output.contains(placement));
    let save_position = output.find("\u{1b}[s").unwrap();
    let transmit_position = output.find("\u{1b}_Ga=t").unwrap();
    let restore_position = output.rfind("\u{1b}[u").unwrap();
    assert!(save_position < transmit_position);
    assert!(transmit_position < restore_position);
}

#[test]
fn kitty_host_display_clear_forces_replacement_next_frame() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let frame_1 = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    assert_eq!(frame_1.matches("\u{1b}_Ga=p,q=2,").count(), 1);

    let frame_2 = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    assert!(!frame_2.contains("\u{1b}_Ga=p,q=2,"));

    let frame_3 = run_kitty_frame_with_host_clear(&parts, vec![kitty_chunk(internal, 1, 0, 0)]);
    assert!(
        frame_3.contains("\u{1b}[2J"),
        "frame must carry the host clear"
    );
    assert_eq!(
        frame_3.matches("\u{1b}_Ga=t").count(),
        1,
        "a host display clear must force the image to be re-transmitted (host may drop image data on 2J)"
    );
    assert_eq!(
        frame_3.matches("\u{1b}_Ga=p,q=2,").count(),
        1,
        "a host display clear must force the placement to be re-emitted"
    );
    let clear_pos = frame_3.find("\u{1b}[2J").unwrap();
    let transmit_pos = frame_3.find("\u{1b}_Ga=t").unwrap();
    let place_pos = frame_3.find("\u{1b}_Ga=p,q=2,").unwrap();
    assert!(
        clear_pos < transmit_pos && transmit_pos < place_pos,
        "after a host clear the order must be 2J, then re-transmit, then re-place"
    );
}

#[test]
fn kitty_clear_string_without_explicit_mark_does_not_invalidate_host_state() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let frame_1 = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 0, 0)], None);
    assert_eq!(frame_1.matches("\u{1b}_Ga=t").count(), 1);

    let frame_2 =
        run_kitty_frame_with_unmarked_clear_string(&parts, vec![kitty_chunk(internal, 1, 0, 0)]);
    assert!(
        frame_2.contains("\u{1b}[2J"),
        "frame must carry the clear string"
    );
    assert!(
        !frame_2.contains("\u{1b}_G"),
        "host state invalidation must depend on the explicit flag, not on byte sniffing"
    );
}

#[test]
fn kitty_diff_move_remove_free_retransmit() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let frame_1 = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 2, 2)], None);
    assert_eq!(frame_1.matches("\u{1b}_Ga=t").count(), 1);
    assert!(frame_1.contains("\u{1b}_Ga=p,q=2,i=2000000000,p=1,"));
    let frame_2 = run_kitty_frame(&parts, vec![kitty_chunk(internal, 1, 2, 5)], None);
    assert!(frame_2.contains("\u{1b}_Ga=p,q=2,i=2000000000,p=1,"));
    assert!(!frame_2.contains("a=d"));
    assert!(!frame_2.contains("\u{1b}_Ga=t"));
    let frame_3 = run_kitty_frame(&parts, vec![], None);
    assert!(frame_3.contains("\u{1b}_Ga=d,q=2,d=i,i=2000000000,p=1\u{1b}\\"));
    assert!(!frame_3.contains("d=I"));
    parts.0.borrow_mut().free(internal);
    let frame_4 = run_kitty_frame(&parts, vec![], None);
    assert!(frame_4.contains("\u{1b}_Ga=d,q=2,d=I,i=2000000000\u{1b}\\"));
    let new_internal = store_test_kitty_image(&parts.0, 30, 40);
    let frame_5 = run_kitty_frame(&parts, vec![kitty_chunk(new_internal, 2, 0, 0)], None);
    assert!(frame_5.contains("\u{1b}_Ga=t,q=2,f=32,o=z,t=d,i=2000000001,"));
}

#[test]
fn kitty_placements_of_pane_dropped_from_visible_set_are_deleted() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let both_panes_visible: HashSet<PaneId> = [PaneId::Terminal(1), PaneId::Terminal(2)]
        .into_iter()
        .collect();
    let frame_1 = run_kitty_frame_for_panes(
        &parts,
        vec![
            (PaneId::Terminal(1), vec![kitty_chunk(internal, 1, 0, 0)]),
            (PaneId::Terminal(2), vec![kitty_chunk(internal, 2, 0, 10)]),
        ],
        both_panes_visible,
    );
    assert_eq!(frame_1.matches("\u{1b}_Ga=p,q=2,").count(), 2);
    assert!(!frame_1.contains("a=d"));

    let only_second_pane_visible: HashSet<PaneId> = [PaneId::Terminal(2)].into_iter().collect();
    let frame_2 = run_kitty_frame_for_panes(
        &parts,
        vec![(PaneId::Terminal(2), vec![kitty_chunk(internal, 2, 0, 10)])],
        only_second_pane_visible,
    );
    assert_eq!(
        frame_2.matches("\u{1b}_Ga=d,q=2,d=i,").count(),
        1,
        "the placement of the pane that left the visible set must be deleted"
    );
    assert!(
        frame_2.contains("\u{1b}_Ga=d,q=2,d=i,i=2000000000,p=1\u{1b}\\"),
        "the deleted placement must be the one belonging to the invisible pane"
    );
}

#[test]
fn kitty_occlusion_crops_exclude_covered_quarter() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 40, 80);
    let pane_geom = create_pane_geom(2, 0, 2, 2);
    let floating_panes_stack = FloatingPanesStack {
        layers: vec![pane_geom],
    };
    let mut chunk = kitty_chunk(internal, 1, 0, 0);
    chunk.source_px_width = 40;
    chunk.source_px_height = 80;
    let output = run_kitty_frame(&parts, vec![chunk], Some(floating_panes_stack));
    let crops = parse_kitty_placement_crops(&output);
    let crop_set: HashSet<(usize, usize, usize, usize, usize, usize)> =
        crops.iter().copied().collect();
    let expected_crop_set: HashSet<(usize, usize, usize, usize, usize, usize)> =
        [(0, 0, 0, 0, 20, 40), (0, 2, 0, 40, 40, 40)]
            .into_iter()
            .collect();
    assert_eq!(crop_set, expected_crop_set);
    let image_area = 40 * 80;
    let covered_area = (4 - 2) * 10 * ((2 - 0) * 20);
    let union_area: usize = crops.iter().map(|(_, _, _, _, w, h)| w * h).sum();
    assert_eq!(union_area, image_area - covered_area);
    let covered_x_range = 20..40;
    let covered_y_range = 0..40;
    for (cell_x, cell_y, _, _, w, h) in &crops {
        let absolute_x = cell_x * 10;
        let absolute_y = cell_y * 20;
        let intersects_horizontally =
            absolute_x < covered_x_range.end && absolute_x + w > covered_x_range.start;
        let intersects_vertically =
            absolute_y < covered_y_range.end && absolute_y + h > covered_y_range.start;
        assert!(
            !(intersects_horizontally && intersects_vertically),
            "crop at ({}, {}) size {}x{} intersects the covered pane rect",
            cell_x,
            cell_y,
            w,
            h
        );
    }
}

#[test]
fn kitty_capability_gating_suppresses_all_apc() {
    let parts_with_false = create_test_kitty_parts();
    parts_with_false
        .1
        .borrow_mut()
        .insert(1, KittyHostCapability::default());
    let internal = store_test_kitty_image(&parts_with_false.0, 30, 40);
    let output = run_kitty_frame(
        &parts_with_false,
        vec![kitty_chunk(internal, 1, 0, 0)],
        None,
    );
    assert!(!output.contains("\u{1b}_G"));
    assert!(!parts_with_false.2.borrow().contains_key(&1));

    let parts_with_absent = create_test_kitty_parts();
    parts_with_absent.1.borrow_mut().clear();
    let internal = store_test_kitty_image(&parts_with_absent.0, 30, 40);
    let output = run_kitty_frame(
        &parts_with_absent,
        vec![kitty_chunk(internal, 1, 0, 0)],
        None,
    );
    assert!(!output.contains("\u{1b}_G"));
    assert!(!parts_with_absent.2.borrow().contains_key(&1));
}

#[test]
fn is_dirty_with_kitty_chunks_and_pending_deletes() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 30, 40);
    let mut output = create_test_kitty_output(&parts);
    let client_ids = create_test_clients(1);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&client_ids, link_handler, None);
    output.add_kitty_image_chunks_to_client(
        1,
        PaneId::Terminal(1),
        vec![kitty_chunk(internal, 1, 0, 0)],
        None,
    );
    assert!(output.is_dirty());
    assert!(output.has_rendered_assets());

    let pending_parts = create_test_kitty_parts();
    let mut transmitted = HashMap::new();
    transmitted.insert((1 as InternalImageId, None), 2_000_000_000u32);
    pending_parts.2.borrow_mut().insert(
        1,
        HostKittyState {
            transmitted,
            ..Default::default()
        },
    );
    let pending_output = create_test_kitty_output(&pending_parts);
    assert!(pending_output.is_dirty());
}

fn extract_kitty_commands(output: &str) -> Vec<Vec<u8>> {
    let bytes = output.as_bytes();
    let mut commands = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b
            && index + 2 < bytes.len()
            && bytes[index + 1] == b'_'
            && bytes[index + 2] == b'G'
        {
            let body_start = index + 3;
            let mut end = body_start;
            while end + 1 < bytes.len() && !(bytes[end] == 0x1b && bytes[end + 1] == b'\\') {
                end += 1;
            }
            commands.push(bytes[body_start..end].to_vec());
            index = end + 2;
        } else {
            index += 1;
        }
    }
    commands
}

#[test]
fn kitty_emitted_bytes_roundtrip_through_our_parser() {
    let parts = create_test_kitty_parts();
    let internal = store_test_kitty_image(&parts.0, 40, 80);
    let mut chunk = kitty_chunk(internal, 1, 2, 3);
    chunk.source_px_x = 5;
    chunk.source_px_y = 7;
    chunk.source_px_width = 20;
    chunk.source_px_height = 40;
    chunk.cell_offset_x = 3;
    chunk.cell_offset_y = 4;
    chunk.z_index = -1;
    let output = run_kitty_frame(&parts, vec![chunk.clone()], None);
    let commands = extract_kitty_commands(&output);
    assert!(
        !commands.is_empty(),
        "expected at least one emitted kitty command"
    );

    let mut parser = KittyCommandParser::new();
    let mut decoded_image: Option<(u32, u32, KittyFormat, usize)> = None;
    let mut placement: Option<crate::panes::kitty_graphics::parser::KittyCommand> = None;
    for raw in &commands {
        match parser.parse(raw) {
            Some(Ok(command)) => match command.action {
                KittyAction::Transmit => {
                    let image = command
                        .image
                        .as_ref()
                        .expect("transmit command must carry decoded image data");
                    decoded_image =
                        Some((image.width, image.height, image.format, image.bytes.len()));
                },
                KittyAction::Display => placement = Some(command),
                _ => {},
            },
            Some(Err(err)) => panic!("emitted command failed to parse: {:?}", err.code),
            None => {},
        }
    }

    let (width, height, format, byte_len) =
        decoded_image.expect("transmit round-trip produced no decoded image");
    assert_eq!((width, height), (40, 80));
    assert_eq!(format, KittyFormat::Rgba32);
    assert_eq!(byte_len, (40 * 80 * 4) as usize);

    let placement = placement.expect("no placement command round-tripped");
    assert_eq!(placement.source_x, chunk.source_px_x as u32);
    assert_eq!(placement.source_y, chunk.source_px_y as u32);
    assert_eq!(placement.source_w, chunk.source_px_width as u32);
    assert_eq!(placement.source_h, chunk.source_px_height as u32);
    assert_eq!(placement.cell_offset_x, chunk.cell_offset_x);
    assert_eq!(placement.cell_offset_y, chunk.cell_offset_y);
    assert_eq!(placement.z_index, chunk.z_index);
    assert!(placement.suppress_cursor_movement);
}

#[test]
fn kitty_host_ids_stay_within_signed_32_bit_range() {
    let parts = create_test_kitty_parts();
    for id in 0..8u64 {
        let internal = store_test_kitty_image(&parts.0, 4, 4);
        let output = run_kitty_frame(&parts, vec![kitty_chunk(internal, id, 0, 0)], None);
        for command in extract_kitty_commands(&output) {
            let text = String::from_utf8(command).unwrap();
            for segment in text.split([',', ';']) {
                if let Some(value) = segment.strip_prefix("i=") {
                    let numeric: i64 = value.parse().unwrap();
                    assert!(
                        numeric <= i32::MAX as i64,
                        "host image id {} exceeds signed 32-bit range (Konsole parses with toInt)",
                        numeric
                    );
                }
                if let Some(value) = segment.strip_prefix("p=") {
                    let numeric: i64 = value.parse().unwrap();
                    assert!(
                        numeric <= i32::MAX as i64,
                        "host placement id {} exceeds signed 32-bit range",
                        numeric
                    );
                }
            }
        }
    }
}

#[test]
fn kitty_cropped_placements_preserve_pixels_after_cell_resize() {
    use crate::panes::kitty_graphics::grid_state::{KittyGrid, KittyVerticalAnchor};
    use crate::panes::kitty_graphics::parser::KittyCommand;

    let colors = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
    ];
    for scaled in [false, true] {
        let parts = create_test_kitty_parts();
        let cell = Rc::new(RefCell::new(Some(SizeInPixels {
            width: 10,
            height: 20,
        })));
        let mut grid = KittyGrid::new(cell.clone(), parts.0.clone());
        let image = DecodedImage {
            bytes: (0..40)
                .flat_map(|y| (0..20).flat_map(move |x| colors[y / 20 * 2 + x / 10]))
                .collect(),
            width: 20,
            height: 40,
            format: KittyFormat::Rgba32,
        };
        let image_id = grid
            .transmit(
                &KittyCommand {
                    image_id: Some(1),
                    ..Default::default()
                },
                image,
            )
            .unwrap();
        let internal = grid.pane_image_id_map()[&image_id];
        for i in 0..4 {
            let command = KittyCommand {
                image_id: Some(image_id),
                placement_id: Some(i as u32 + 1),
                source_x: (i % 2 * 10) as u32,
                source_y: (i / 2 * 20) as u32,
                source_w: 10,
                source_h: 20,
                columns: u32::from(scaled),
                rows: u32::from(scaled),
                ..Default::default()
            };
            grid.place(
                image_id,
                internal,
                &command,
                (i * 20, 0),
                cell.borrow().unwrap(),
                KittyVerticalAnchor {
                    canonical_line: 0,
                    offset_px_from_line_start: 0,
                },
            )
            .unwrap();
        }
        let mut host_images = HashMap::new();
        let mut host_placements = std::collections::BTreeMap::<u32, KittyCommand>::new();
        for size in [(10, 20), (15, 30)] {
            *cell.borrow_mut() = Some(SizeInPixels {
                width: size.0,
                height: size.1,
            });
            grid.character_cell_size_possibly_changed();
            let chunks = grid.viewport_kitty_chunks(20, 0, 50, 0, 0);
            let output = run_kitty_frame(&parts, chunks, None);
            let mut parser = KittyCommandParser::new();
            for raw in extract_kitty_commands(&output) {
                if let Some(command) = parser.parse(&raw) {
                    let command = command.unwrap();
                    match command.action {
                        KittyAction::Transmit => {
                            host_images.insert(command.image_id.unwrap(), command.image.unwrap());
                        },
                        KittyAction::Display => {
                            host_placements.insert(command.placement_id.unwrap(), command);
                        },
                        KittyAction::Delete => {
                            let id = command.image_id.unwrap();
                            host_images.remove(&id);
                            host_placements.retain(|_, placement| placement.image_id != Some(id));
                        },
                        _ => {},
                    }
                }
            }
            assert_eq!(host_placements.len(), 4);
            assert_eq!(host_images.len(), if scaled { 4 } else { 1 });
            for (i, command) in host_placements.values().enumerate() {
                let image = &host_images[&command.image_id.unwrap()];
                let expected_size = if scaled { size } else { (10, 20) };
                assert_eq!(
                    (command.source_w as usize, command.source_h as usize),
                    expected_size
                );
                for y in command.source_y..command.source_y + command.source_h {
                    for x in command.source_x..command.source_x + command.source_w {
                        let offset = ((y * image.width + x) * 4) as usize;
                        assert_eq!(
                            &image.bytes[offset..offset + 4],
                            &colors[i],
                            "scaled={scaled}, cell={size:?}, placement={i}"
                        );
                    }
                }
            }
            let scaled_bytes = if scaled { 4 * size.0 * size.1 * 4 } else { 0 };
            assert_eq!(parts.0.borrow().total_bytes(), 20 * 40 * 4 + scaled_bytes);
        }
    }
}

mod kitty_placements_on_the_host {
    use super::super::super::{flatten_kitty_frame, HostKittyState, KittyFrameInput};
    use super::{create_test_kitty_parts, extract_kitty_commands, run_kitty_frame, KittyTestParts};
    use crate::panes::kitty_graphics::grid_state::{KittyGrid, KittyVerticalAnchor};
    use crate::panes::kitty_graphics::parser::{
        DecodedImage, KittyAction, KittyCommand, KittyCommandParser, KittyFormat,
    };
    use crate::panes::PaneId;
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;
    use zellij_utils::pane_size::SizeInPixels;
    use zellij_utils::structured_render::GraphicsRecord;

    const CELL: SizeInPixels = SizeInPixels {
        width: 10,
        height: 20,
    };

    struct Host {
        parts: KittyTestParts,
        structured: Option<HostKittyState>,
        images: HashSet<u64>,
        placements: HashSet<(u64, u64)>,
    }

    impl Host {
        fn new(structured: bool) -> Self {
            Host {
                parts: create_test_kitty_parts(),
                structured: structured.then(HostKittyState::default),
                images: HashSet::new(),
                placements: HashSet::new(),
            }
        }
        fn frame(&mut self, grid: &KittyGrid) -> usize {
            let chunks = grid.viewport_kitty_chunks(20, 0, 50, 0, 0);
            match self.structured.as_mut() {
                Some(host_state) => {
                    let mut records = Vec::new();
                    flatten_kitty_frame(
                        KittyFrameInput {
                            chunks_by_pane: HashMap::from([(PaneId::Terminal(1), chunks)]),
                            rendered_panes: HashSet::from([PaneId::Terminal(1)]),
                            visible_panes: None,
                            kitty_image_store: &mut *self.parts.0.borrow_mut(),
                            host_state,
                            host_display_cleared: false,
                            compressed: false,
                            local_media: false,
                        },
                        &mut records,
                    );
                    let sent = records.len();
                    for record in records {
                        match record {
                            GraphicsRecord::Residency { id, .. } => self.transmit(id),
                            GraphicsRecord::Placement {
                                image_id,
                                placement_id,
                                ..
                            } => self.place(image_id, placement_id),
                            GraphicsRecord::DeletePlacement {
                                image_id,
                                placement_id,
                            } => self.delete_placement(image_id, placement_id),
                            GraphicsRecord::DeleteImage { id } => self.delete_image(id),
                            other => panic!("the host got {:?}", other),
                        }
                    }
                    sent
                },
                None => {
                    let output = run_kitty_frame(&self.parts, chunks, None);
                    let commands = extract_kitty_commands(&output);
                    let sent = commands.len();
                    let mut parser = KittyCommandParser::new();
                    for raw in commands {
                        let Some(command) = parser.parse(&raw) else {
                            continue;
                        };
                        let command = command.unwrap();
                        let image = command.image_id.unwrap() as u64;
                        match (
                            command.action,
                            command.delete_specifier,
                            command.placement_id,
                        ) {
                            (KittyAction::Transmit, _, _) => self.transmit(image),
                            (KittyAction::Display, _, Some(placement)) => {
                                self.place(image, placement as u64)
                            },
                            (KittyAction::Delete, Some('i'), Some(placement)) => {
                                self.delete_placement(image, placement as u64)
                            },
                            (KittyAction::Delete, Some('I'), None) => self.delete_image(image),
                            other => panic!("the host got {:?}", other),
                        }
                    }
                    sent
                },
            }
        }
        fn transmit(&mut self, image: u64) {
            self.images.insert(image);
        }
        fn place(&mut self, image: u64, placement: u64) {
            assert!(
                self.images.contains(&image),
                "a placement of an image the host does not have"
            );
            self.placements.insert((image, placement));
        }
        fn delete_placement(&mut self, image: u64, placement: u64) {
            self.placements.remove(&(image, placement));
        }
        fn delete_image(&mut self, image: u64) {
            self.images.remove(&image);
            self.placements.retain(|(placed, _)| *placed != image);
        }
    }

    fn grid_with_an_image(host: &Host) -> (KittyGrid, Rc<RefCell<Option<SizeInPixels>>>) {
        let cell = Rc::new(RefCell::new(Some(CELL)));
        let mut grid = KittyGrid::new(cell.clone(), host.parts.0.clone());
        grid.transmit(
            &KittyCommand {
                image_id: Some(1),
                ..Default::default()
            },
            DecodedImage {
                bytes: vec![255; 20 * 40 * 4],
                width: 20,
                height: 40,
                format: KittyFormat::Rgba32,
            },
        )
        .unwrap();
        (grid, cell)
    }

    fn place(grid: &mut KittyGrid, placement_id: u32, x: usize, columns: u32, rows: u32) {
        let internal = grid.pane_image_id_map()[&1];
        grid.place(
            1,
            internal,
            &KittyCommand {
                image_id: Some(1),
                placement_id: Some(placement_id),
                columns,
                rows,
                ..Default::default()
            },
            (x, 0),
            CELL,
            KittyVerticalAnchor {
                canonical_line: 0,
                offset_px_from_line_start: 0,
            },
        )
        .unwrap();
    }

    #[test]
    fn a_placement_that_a_cell_size_change_moves_to_another_image_leaves_none_behind() {
        for structured in [false, true] {
            let mut host = Host::new(structured);
            let (mut grid, cell) = grid_with_an_image(&host);
            place(&mut grid, 1, 0, 2, 2);
            host.frame(&grid);
            let at_the_size_of_the_image = host.placements.clone();
            let the_image = host.images.clone();
            assert_eq!(at_the_size_of_the_image.len(), 1, "structured={structured}");
            assert_eq!(the_image.len(), 1, "structured={structured}");

            *cell.borrow_mut() = Some(SizeInPixels {
                width: 15,
                height: 30,
            });
            grid.character_cell_size_possibly_changed();
            host.frame(&grid);
            assert_eq!(host.placements.len(), 1, "structured={structured}");
            assert!(
                host.placements
                    .iter()
                    .all(|(image, _)| !the_image.contains(image)),
                "structured={structured}"
            );
            assert_eq!(host.images.len(), 2, "structured={structured}");
            assert!(
                host.images.is_superset(&the_image),
                "structured={structured}"
            );

            *cell.borrow_mut() = Some(CELL);
            grid.character_cell_size_possibly_changed();
            host.frame(&grid);
            assert_eq!(host.placements.len(), 1, "structured={structured}");
            assert_eq!(host.images, the_image, "structured={structured}");
        }
    }

    #[test]
    fn a_placement_that_moves_to_another_image_leaves_the_others_of_its_former_image() {
        for structured in [false, true] {
            let mut host = Host::new(structured);
            let (mut grid, _cell) = grid_with_an_image(&host);
            place(&mut grid, 1, 0, 3, 1);
            place(&mut grid, 2, 40, 3, 1);
            host.frame(&grid);
            let both_on_one_image = host.placements.clone();
            let the_former_image = host.images.clone();
            assert_eq!(both_on_one_image.len(), 2, "structured={structured}");
            assert_eq!(the_former_image.len(), 1, "structured={structured}");

            place(&mut grid, 1, 0, 4, 1);
            host.frame(&grid);
            assert_eq!(host.placements.len(), 2, "structured={structured}");
            assert_eq!(
                host.placements.intersection(&both_on_one_image).count(),
                1,
                "structured={structured}"
            );
            assert_eq!(
                host.placements
                    .iter()
                    .filter(|(image, _)| the_former_image.contains(image))
                    .count(),
                1,
                "structured={structured}"
            );
            assert_eq!(host.images.len(), 2, "structured={structured}");
            assert_eq!(host.frame(&grid), 0, "structured={structured}");

            place(&mut grid, 1, 0, 3, 1);
            host.frame(&grid);
            assert_eq!(
                host.placements, both_on_one_image,
                "structured={structured}"
            );
            assert_eq!(host.images.len(), 2, "structured={structured}");
        }
    }
}

mod cursor_shape_on_the_wire {
    use super::super::super::wire_cursor_shape;
    use crate::panes::terminal_character::CursorShape;
    use zellij_utils::structured_render::{
        CURSOR_BLINKING, CURSOR_SHAPE_BEAM, CURSOR_SHAPE_BLOCK, CURSOR_SHAPE_DEFAULT,
        CURSOR_SHAPE_UNDERLINE,
    };

    fn wire(shape: CursorShape) -> u8 {
        wire_cursor_shape(shape.get_csi_str())
    }

    #[test]
    fn a_pane_that_asked_for_nothing_is_distinguishable_from_one_that_asked_for_a_block() {
        assert_eq!(wire(CursorShape::Initial), CURSOR_SHAPE_DEFAULT);
        assert_eq!(wire(CursorShape::Block), CURSOR_SHAPE_BLOCK);
        assert_ne!(wire(CursorShape::Initial), wire(CursorShape::Block));
    }

    #[test]
    fn every_shape_keeps_its_own_encoding_and_its_own_blink_bit() {
        for (shape, expected) in [
            (CursorShape::Block, CURSOR_SHAPE_BLOCK),
            (
                CursorShape::BlinkingBlock,
                CURSOR_SHAPE_BLOCK | CURSOR_BLINKING,
            ),
            (CursorShape::Underline, CURSOR_SHAPE_UNDERLINE),
            (
                CursorShape::BlinkingUnderline,
                CURSOR_SHAPE_UNDERLINE | CURSOR_BLINKING,
            ),
            (CursorShape::Beam, CURSOR_SHAPE_BEAM),
            (
                CursorShape::BlinkingBeam,
                CURSOR_SHAPE_BEAM | CURSOR_BLINKING,
            ),
        ] {
            assert_eq!(wire(shape), expected, "{:?}", shape);
        }
    }

    #[test]
    fn an_unrecognised_request_is_no_request_at_all() {
        assert_eq!(wire_cursor_shape("\u{1b}[9 q"), CURSOR_SHAPE_DEFAULT);
        assert_eq!(wire_cursor_shape(""), CURSOR_SHAPE_DEFAULT);
    }
}

mod links_on_the_wire {
    use super::super::super::{Output, StructuredClientState};
    use crate::output::CharacterChunk;
    use crate::panes::kitty_graphics::store::KittyImageStore;
    use crate::panes::sixel::SixelImageStore;
    use crate::panes::terminal_character::{RcCharacterStyles, DEFAULT_STYLES};
    use crate::panes::{LinkHandler, TerminalCharacter};
    use crate::{ClientId, RenderPayload};
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;
    use zellij_utils::pane_size::{Size, SizeInPixels};
    use zellij_utils::structured_render::{decode, LinkEntry};

    const CLIENT: ClientId = 1;

    struct Harness {
        output: Output,
        links: Rc<RefCell<LinkHandler>>,
        clients: Rc<RefCell<HashMap<ClientId, StructuredClientState>>>,
        size: Size,
    }

    impl Harness {
        fn new(rows: usize, cols: usize) -> Self {
            let size = Size { rows, cols };
            let clients = Rc::new(RefCell::new(HashMap::new()));
            {
                let mut held = clients.borrow_mut();
                let state = held
                    .entry(CLIENT)
                    .or_insert_with(StructuredClientState::default);
                state.enabled = true;
                state.reset_viewport(size);
            }
            let mut output = Output::new(
                Rc::new(RefCell::new(SixelImageStore::default())),
                Rc::new(RefCell::new(Some(SizeInPixels {
                    height: 20,
                    width: 10,
                }))),
                true,
                true,
                Rc::new(RefCell::new(KittyImageStore::default())),
                Rc::new(RefCell::new(HashMap::new())),
                Rc::new(RefCell::new(HashMap::new())),
                Rc::new(RefCell::new(HashMap::new())),
                Rc::new(RefCell::new(HashMap::new())),
                clients.clone(),
            );
            let links = Rc::new(RefCell::new(LinkHandler::new()));
            output.add_clients(&HashSet::from([CLIENT]), links.clone(), None);
            Harness {
                output,
                links,
                clients,
                size,
            }
        }

        fn anchor(&self, params: &str, uri: &str) -> RcCharacterStyles {
            let mut styles = DEFAULT_STYLES;
            styles.link_anchor =
                self.links
                    .borrow_mut()
                    .dispatch_osc8(&[b"8", params.as_bytes(), uri.as_bytes()]);
            RcCharacterStyles::from(styles)
        }

        fn detected(&self, uri: &str) -> RcCharacterStyles {
            let mut styles = DEFAULT_STYLES;
            styles.link_anchor = Some(self.links.borrow_mut().new_link_from_url(uri.to_owned()));
            RcCharacterStyles::from(styles)
        }

        fn chunk(
            &self,
            y: usize,
            x: usize,
            runs: &[(&str, Option<RcCharacterStyles>)],
        ) -> CharacterChunk {
            let mut characters = Vec::new();
            for (text, styles) in runs {
                for character in text.chars() {
                    characters.push(match styles {
                        Some(styles) => TerminalCharacter::new_styled(character, styles.clone()),
                        None => TerminalCharacter::new(character),
                    });
                }
            }
            CharacterChunk::new(characters, x, y)
        }

        fn frame(&mut self, chunks: Vec<CharacterChunk>) -> Frame {
            self.output
                .add_clients(&HashSet::from([CLIENT]), self.links.clone(), None);
            self.output
                .add_character_chunks_to_client(CLIENT, chunks, None)
                .unwrap();
            let mut payloads = self.output.serialize().unwrap();
            match payloads.remove(&CLIENT) {
                Some(RenderPayload::Frame(frame)) => Frame::of(&frame, self.size),
                other => panic!("the structured client got {:?}", other),
            }
        }

        fn force_full_repaint(&mut self) {
            self.clients
                .borrow_mut()
                .get_mut(&CLIENT)
                .unwrap()
                .force_full_repaint = true;
        }
    }

    struct Frame {
        ids: Vec<Vec<u8>>,
        table: Vec<LinkEntry>,
    }

    impl Frame {
        fn of(frame: &[u8], size: Size) -> Self {
            let view = decode(frame).expect("the server emitted an undecodable frame");
            let mut ids = vec![vec![0u8; size.cols]; size.rows];
            for (record, cells) in view.rows() {
                for (offset, cell) in cells.iter().enumerate() {
                    ids[record.y as usize][record.x0 as usize + offset] = cell.link;
                }
            }
            Frame {
                ids,
                table: view.links().entries,
            }
        }

        fn uri(&self, id: u8) -> Option<&str> {
            self.table
                .iter()
                .find(|entry| entry.id == id)
                .map(|entry| entry.uri.as_str())
        }

        fn row(&self, y: usize) -> &[u8] {
            &self.ids[y]
        }
    }

    #[test]
    fn a_linked_cell_carries_an_id_the_table_resolves() {
        let mut harness = Harness::new(2, 20);
        let anchor = harness.anchor("id=1", "https://example.com/one");
        let chunk = harness.chunk(0, 0, &[("ab", Some(anchor)), (" cd", None)]);
        let frame = harness.frame(vec![chunk]);

        assert_eq!(&frame.row(0)[..5], &[1, 1, 0, 0, 0]);
        assert_eq!(frame.uri(1), Some("https://example.com/one"));
        assert_eq!(frame.table.len(), 1);
    }

    #[test]
    fn a_frame_that_links_nothing_carries_no_table() {
        let mut harness = Harness::new(2, 20);
        let chunk = harness.chunk(0, 0, &[("plain", None)]);
        let frame = harness.frame(vec![chunk]);
        assert!(frame.table.is_empty());
        assert!(frame.row(0).iter().all(|id| *id == 0));
    }

    #[test]
    fn a_link_split_across_a_line_wrap_keeps_one_id() {
        let mut harness = Harness::new(3, 6);
        let anchor = harness.anchor("id=1", "https://example.com/wrapped");
        let first = harness.chunk(0, 3, &[("abc", Some(anchor.clone()))]);
        let second = harness.chunk(1, 0, &[("def", Some(anchor))]);
        let frame = harness.frame(vec![first, second]);

        assert_eq!(frame.row(0), &[0, 0, 0, 1, 1, 1]);
        assert_eq!(frame.row(1), &[1, 1, 1, 0, 0, 0]);
        assert_eq!(frame.table.len(), 1, "one url, one entry");
    }

    #[test]
    fn two_starts_that_name_the_same_url_share_one_id() {
        let mut harness = Harness::new(1, 20);
        let first = harness.anchor("id=7", "https://example.com/joined");
        let second = harness.anchor("id=7", "https://example.com/joined");
        let third = harness.anchor("", "https://example.com/joined");
        let chunk = harness.chunk(
            0,
            0,
            &[
                ("ab", Some(first)),
                ("  ", None),
                ("cd", Some(second)),
                ("  ", None),
                ("ef", Some(third)),
            ],
        );
        let frame = harness.frame(vec![chunk]);

        assert_eq!(&frame.row(0)[..10], &[1, 1, 0, 0, 1, 1, 0, 0, 1, 1]);
        assert_eq!(frame.table.len(), 1);
    }

    #[test]
    fn an_auto_detected_url_travels_like_any_other_link() {
        let mut harness = Harness::new(1, 20);
        let detected = harness.detected("https://example.com/detected");
        let chunk = harness.chunk(0, 0, &[("url", Some(detected))]);
        let frame = harness.frame(vec![chunk]);

        assert_eq!(&frame.row(0)[..4], &[1, 1, 1, 0]);
        assert_eq!(frame.uri(1), Some("https://example.com/detected"));
    }

    #[test]
    fn a_table_entry_is_stated_once_and_not_restated_while_it_is_live() {
        let mut harness = Harness::new(2, 20);
        let anchor = harness.anchor("", "https://example.com/once");
        let first = harness.chunk(0, 0, &[("ab", Some(anchor.clone()))]);
        assert_eq!(harness.frame(vec![first]).table.len(), 1);

        let second = harness.chunk(1, 0, &[("cd", Some(anchor))]);
        let frame = harness.frame(vec![second]);
        assert!(
            frame.table.is_empty(),
            "the client already holds the entry: {:?}",
            frame.table
        );
        assert_eq!(&frame.row(1)[..3], &[1, 1, 0]);
    }

    #[test]
    fn an_id_is_reused_only_once_no_cell_on_screen_carries_it() {
        let mut harness = Harness::new(1, 4);
        let first = harness.anchor("", "https://example.com/first");
        let chunk = harness.chunk(0, 0, &[("ab", Some(first))]);
        assert_eq!(
            harness.frame(vec![chunk]).uri(1),
            Some("https://example.com/first")
        );

        let second = harness.anchor("", "https://example.com/second");
        let chunk = harness.chunk(0, 0, &[("cd", Some(second))]);
        let frame = harness.frame(vec![chunk]);
        assert_eq!(
            frame.uri(2),
            Some("https://example.com/second"),
            "the first id is still on screen, so the second link gets its own"
        );

        let chunk = harness.chunk(0, 0, &[("ef", None)]);
        harness.frame(vec![chunk]);

        let third = harness.anchor("", "https://example.com/third");
        let chunk = harness.chunk(0, 0, &[("gh", Some(third))]);
        let frame = harness.frame(vec![chunk]);
        assert_eq!(
            frame.uri(1),
            Some("https://example.com/third"),
            "with the screen clear of links the lowest id is free again"
        );
    }

    #[test]
    fn the_two_hundred_and_fifty_sixth_live_link_renders_as_plain_text() {
        let mut harness = Harness::new(1, 512);
        let mut runs = Vec::new();
        for index in 0..256 {
            runs.push((
                "x",
                Some(harness.anchor("", &format!("https://example.com/{}", index))),
            ));
        }
        let runs: Vec<(&str, Option<RcCharacterStyles>)> = runs
            .into_iter()
            .map(|(text, styles)| (text, styles))
            .collect();
        let chunk = harness.chunk(0, 0, &runs);
        let frame = harness.frame(vec![chunk]);

        assert_eq!(frame.table.len(), 255);
        assert_eq!(&frame.row(0)[254..257], &[255, 0, 0]);
        assert!(
            frame.uri(0).is_none(),
            "the overflowing link must be plain text, never a wrong link"
        );
    }

    #[test]
    fn a_url_too_long_for_the_wire_is_carried_as_plain_text() {
        let mut harness = Harness::new(1, 20);
        let long = format!("https://example.com/{}", "a".repeat(4096));
        let anchor = harness.anchor("", &long);
        let chunk = harness.chunk(0, 0, &[("ab", Some(anchor))]);
        let frame = harness.frame(vec![chunk]);

        assert!(
            frame.table.is_empty(),
            "an absurd url must not be allowed to bloat the frame"
        );
        assert_eq!(&frame.row(0)[..3], &[0, 0, 0]);
    }

    #[test]
    fn a_full_repaint_starts_a_new_generation_and_restates_the_table() {
        let mut harness = Harness::new(1, 20);
        let anchor = harness.anchor("", "https://example.com/kept");
        let chunk = harness.chunk(0, 0, &[("ab", Some(anchor.clone()))]);
        assert_eq!(harness.frame(vec![chunk]).table.len(), 1);

        harness.force_full_repaint();
        let chunk = harness.chunk(0, 0, &[("ab", Some(anchor))]);
        let frame = harness.frame(vec![chunk]);
        assert_eq!(
            frame.uri(1),
            Some("https://example.com/kept"),
            "a repaint restates the table rather than trusting the client to have kept it"
        );
    }
}

mod blink_serialization {
    use crate::panes::terminal_character::{AnsiCode, DEFAULT_STYLES, RESET_STYLES};

    fn emitted(fast: Option<AnsiCode>, slow: Option<AnsiCode>) -> String {
        format!("{}", DEFAULT_STYLES.blink_fast(fast).blink_slow(slow))
    }

    #[test]
    fn the_shared_blink_cancel_is_emitted_once_and_never_after_an_on() {
        let on = Some(AnsiCode::On);
        let reset = Some(AnsiCode::Reset);
        for (fast, slow, expected) in [
            (None, None, ""),
            (None, on, "\u{1b}[5m"),
            (None, reset, "\u{1b}[25m"),
            (on, None, "\u{1b}[6m"),
            (on, on, "\u{1b}[6m\u{1b}[5m"),
            (on, reset, "\u{1b}[25m\u{1b}[6m"),
            (reset, None, "\u{1b}[25m"),
            (reset, on, "\u{1b}[25m\u{1b}[5m"),
            (reset, reset, "\u{1b}[25m"),
        ] {
            assert_eq!(
                emitted(fast, slow),
                expected,
                "fast={:?} slow={:?}",
                fast,
                slow
            );
        }
    }

    #[test]
    fn a_fast_blink_only_style_no_longer_cancels_itself() {
        let emitted = format!("{}", RESET_STYLES.blink_fast(Some(AnsiCode::On)));
        let at = emitted.find("\u{1b}[6m").expect("the fast blink code");
        assert!(!emitted[at..].contains("\u{1b}[25m"), "{:?}", emitted);
        assert_eq!(emitted.matches("\u{1b}[25m").count(), 1, "{:?}", emitted);
    }

    #[test]
    fn a_slow_blink_only_style_emits_what_it_always_emitted() {
        let emitted = format!("{}", RESET_STYLES.blink_slow(Some(AnsiCode::On)));
        assert!(emitted.contains("\u{1b}[25m\u{1b}[5m"), "{:?}", emitted);
        assert_eq!(emitted.matches("\u{1b}[25m").count(), 1, "{:?}", emitted);
    }

    #[test]
    fn the_cancel_shared_by_bold_and_dim_reasserts_bold() {
        let emitted = format!(
            "{}",
            RESET_STYLES
                .bold(Some(AnsiCode::On))
                .dim(Some(AnsiCode::Reset))
        );
        let last_cancel = emitted.rfind("\u{1b}[22m").expect("the shared cancel");
        assert!(
            emitted[last_cancel..].contains("\u{1b}[1m"),
            "{:?}",
            emitted
        );
    }
}

mod scroll_hints_on_the_wire {
    use super::super::super::{scroll_hints, PaneScroll, TrackedScroll};
    use crate::panes::PaneId;
    use std::collections::HashMap;
    use zellij_utils::structured_render::{PaneRect, ScrollEntry, ScrollRecord};

    fn rect(rows: u16) -> PaneRect {
        PaneRect {
            x: 0,
            y: 0,
            cols: 40,
            rows,
            top: 1,
            bottom: 1,
            left: 1,
            right: 1,
            flags: 0,
        }
    }

    fn pane(id: u32, rows: u16, state: Option<(usize, u64)>) -> (PaneRect, PaneScroll) {
        (rect(rows), PaneScroll::of(PaneId::Terminal(id), state))
    }

    fn record(entries: &[(u16, i16)]) -> ScrollRecord {
        ScrollRecord {
            entries: entries
                .iter()
                .map(|&(pane, lines)| ScrollEntry { pane, lines })
                .collect(),
        }
    }

    #[test]
    fn a_pane_seen_for_the_first_time_has_no_hint() {
        let mut tracked: HashMap<PaneId, TrackedScroll> = HashMap::new();
        assert!(scroll_hints(&mut tracked, &[pane(1, 20, Some((5, 0)))], false).is_empty());
        assert_eq!(
            scroll_hints(&mut tracked, &[pane(1, 20, Some((8, 0)))], false),
            record(&[(0, 3)])
        );
    }

    #[test]
    fn the_hint_names_the_pane_by_its_index_in_the_rectangle_list() {
        let mut tracked = HashMap::new();
        let before = [pane(1, 20, Some((0, 0))), pane(2, 20, Some((10, 0)))];
        scroll_hints(&mut tracked, &before, false);
        let after = [pane(1, 20, Some((0, 0))), pane(2, 20, Some((4, 0)))];
        assert_eq!(
            scroll_hints(&mut tracked, &after, false),
            record(&[(1, -6)])
        );
    }

    #[test]
    fn a_changed_epoch_or_size_resets_the_baseline_without_a_hint() {
        let mut tracked = HashMap::new();
        scroll_hints(&mut tracked, &[pane(1, 20, Some((0, 0)))], false);
        assert!(scroll_hints(&mut tracked, &[pane(1, 20, Some((5, 1)))], false).is_empty());
        assert!(scroll_hints(&mut tracked, &[pane(1, 18, Some((7, 1)))], false).is_empty());
        assert_eq!(
            scroll_hints(&mut tracked, &[pane(1, 18, Some((9, 1)))], false),
            record(&[(0, 2)])
        );
    }

    #[test]
    fn a_pane_without_a_scroll_state_forgets_its_baseline() {
        let mut tracked = HashMap::new();
        scroll_hints(&mut tracked, &[pane(1, 20, Some((0, 0)))], false);
        assert!(scroll_hints(&mut tracked, &[pane(1, 20, None)], false).is_empty());
        assert!(scroll_hints(&mut tracked, &[pane(1, 20, Some((4, 0)))], false).is_empty());
    }

    #[test]
    fn a_pane_that_disappears_and_returns_has_no_hint() {
        let mut tracked = HashMap::new();
        scroll_hints(&mut tracked, &[pane(1, 20, Some((0, 0)))], false);
        scroll_hints(&mut tracked, &[], false);
        assert!(scroll_hints(&mut tracked, &[pane(1, 20, Some((4, 0)))], false).is_empty());
    }

    #[test]
    fn a_suppressed_frame_sends_nothing_but_moves_the_baseline() {
        let mut tracked = HashMap::new();
        scroll_hints(&mut tracked, &[pane(1, 20, Some((0, 0)))], false);
        assert!(scroll_hints(&mut tracked, &[pane(1, 20, Some((4, 0)))], true).is_empty());
        assert_eq!(
            scroll_hints(&mut tracked, &[pane(1, 20, Some((5, 0)))], false),
            record(&[(0, 1)])
        );
    }
}

const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";

fn cells_of(parts: &[(&str, usize)]) -> Vec<TerminalCharacter> {
    parts
        .iter()
        .map(|(text, width)| {
            TerminalCharacter::from_cluster(text, *width, Default::default()).unwrap()
        })
        .collect()
}

fn family_cells() -> Vec<TerminalCharacter> {
    cells_of(&[
        ("\u{1F468}\u{200D}", 2),
        ("\u{1F469}\u{200D}", 2),
        ("\u{1F467}", 2),
    ])
}

fn ansi_for(chunk: CharacterChunk, max_size: Option<Size>) -> String {
    super::super::serialize_chunks(vec![chunk], None, None, None, true, true, max_size, None)
        .unwrap()
}

fn grouped_chunk(cells: Vec<TerminalCharacter>, x: usize, y: usize) -> CharacterChunk {
    let mut chunk = CharacterChunk::new(cells, x, y);
    chunk.may_have_groups = true;
    chunk
}

#[test]
fn a_plain_ascii_chunk_serializes_exactly_as_before() {
    let output = ansi_for(create_character_chunk_from_str("abc", 2, 1), None);
    assert_eq!(output, "\u{1b}[2;3H\u{1b}[mabc");
}

#[test]
fn a_cell_with_combining_marks_is_written_without_erase_or_column_moves() {
    let output = ansi_for(
        CharacterChunk::new(cells_of(&[("e\u{0301}\u{0302}", 1), ("x", 1)]), 0, 0),
        None,
    );
    assert_eq!(output, "\u{1b}[1;1H\u{1b}[me\u{0301}\u{0302}x");
}

#[test]
fn a_warning_sign_with_vs16_depends_on_its_stored_width() {
    let narrow = ansi_for(
        CharacterChunk::new(cells_of(&[("\u{26A0}\u{FE0F}", 1)]), 0, 0),
        None,
    );
    assert_eq!(narrow, "\u{1b}[1;1H\u{1b}[m\u{26A0}");
    let wide = ansi_for(
        CharacterChunk::new(cells_of(&[("\u{26A0}\u{FE0F}", 2)]), 0, 0),
        None,
    );
    assert_eq!(
        wide,
        "\u{1b}[1;1H\u{1b}[m\u{1b}[2X\u{26A0}\u{FE0F}\u{1b}[3G"
    );
}

#[test]
fn a_family_group_is_erased_written_and_followed_by_a_column_move() {
    let mut cells = cells_of(&[("a", 1)]);
    cells.extend(family_cells());
    cells.extend(cells_of(&[("b", 1)]));
    let output = ansi_for(grouped_chunk(cells, 4, 0), None);
    assert_eq!(
        output,
        format!("\u{1b}[1;5H\u{1b}[ma\u{1b}[6X{}\u{1b}[12Gb", FAMILY)
    );
}

#[test]
fn skin_tone_flag_and_conjunct_groups_are_complex_units() {
    for (parts, text, columns) in [
        (
            vec![("\u{1F44D}", 2), ("\u{1F3FD}", 2)],
            "\u{1F44D}\u{1F3FD}",
            4,
        ),
        (
            vec![("\u{1F1E9}", 1), ("\u{1F1EA}", 1)],
            "\u{1F1E9}\u{1F1EA}",
            2,
        ),
        (
            vec![("\u{0915}\u{094D}", 1), ("\u{0937}", 1)],
            "\u{0915}\u{094D}\u{0937}",
            2,
        ),
    ] {
        let output = ansi_for(grouped_chunk(cells_of(&parts), 0, 0), None);
        assert_eq!(
            output,
            format!(
                "\u{1b}[1;1H\u{1b}[m\u{1b}[{}X{}\u{1b}[{}G",
                columns,
                text,
                columns + 1
            )
        );
    }
}

#[test]
fn a_row_without_the_group_flag_never_groups() {
    let output = ansi_for(CharacterChunk::new(family_cells(), 0, 0), None);
    assert!(!output.contains("\u{1b}[6X"), "output={:?}", output);
}

#[test]
fn cells_with_different_styles_are_not_grouped() {
    let mut cells = family_cells();
    cells[1]
        .styles
        .update(|styles| styles.bold = Some(crate::panes::terminal_character::AnsiCode::On));
    let output = ansi_for(grouped_chunk(cells, 0, 0), None);
    assert!(!output.contains("\u{1b}[6X"), "output={:?}", output);
}

#[test]
fn a_group_with_its_middle_overwritten_is_drawn_as_separate_units() {
    let cells = cells_of(&[("\u{1F468}\u{200D}", 2), ("x", 1), ("\u{1F467}", 2)]);
    let output = ansi_for(grouped_chunk(cells, 0, 0), None);
    assert!(!output.contains('X'), "output={:?}", output);
    assert!(output.ends_with("\u{1F468}\u{200D}x\u{1F467}"));
}

#[test]
fn a_selection_covering_a_group_keeps_it_grouped() {
    let mut chunk = grouped_chunk(family_cells(), 0, 0);
    let mut selection = crate::panes::Selection::default();
    selection.start(zellij_utils::position::Position::new(0, 0));
    selection.end(zellij_utils::position::Position::new(0, 6));
    chunk.add_selection_and_colors(
        super::super::HighlightSelection {
            selection,
            bg: Some(AnsiCode::ColorIndex(4)),
            fg: Some(AnsiCode::ColorIndex(7)),
            bold: false,
            italic: false,
            underline: false,
            layer: zellij_utils::data::HighlightLayer::ActionFeedback,
        },
        0,
        0,
    );
    let output = ansi_for(chunk, None);
    assert!(
        output.contains(&format!("\u{1b}[6X{}\u{1b}[7G", FAMILY)),
        "output={:?}",
        output
    );
}

#[test]
fn the_size_cut_off_never_cuts_a_unit() {
    let mut cells = cells_of(&[("a", 1)]);
    cells.extend(family_cells());
    let output = ansi_for(grouped_chunk(cells, 0, 0), Some(Size { rows: 5, cols: 4 }));
    assert_eq!(output, "\u{1b}[1;1H\u{1b}[ma");
}

#[test]
fn cutting_the_middle_out_of_wide_and_grouped_cells_leaves_blanks() {
    let mut chunk = CharacterChunk::new(cells_of(&[("a", 1), ("\u{17D8}", 3), ("b", 1)]), 0, 0);
    let (left, right) = chunk.cut_middle_out(2, 3).unwrap();
    let text = |cells: &[TerminalCharacter]| -> String {
        cells.iter().map(|c| c.text().into_owned()).collect()
    };
    assert_eq!(text(&left), "a ");
    assert_eq!(text(&right), " b");
    let mut chunk = grouped_chunk(family_cells(), 0, 0);
    let (left, right) = chunk.cut_middle_out(1, 3).unwrap();
    assert_eq!(left.iter().map(|c| c.width()).sum::<usize>(), 1);
    assert_eq!(right.iter().map(|c| c.width()).sum::<usize>(), 3);
    assert!(left.iter().all(|c| c.text() == " "));
    assert_eq!(text(&right), " \u{1F467}");
}

#[test]
fn draining_across_a_width_three_cell_pads_both_sides() {
    let mut chunk = CharacterChunk::new(cells_of(&[("\u{17D8}", 3), ("b", 1)]), 0, 0);
    let drained: Vec<TerminalCharacter> = chunk.drain_by_width(1).collect();
    assert_eq!(drained.len(), 1);
    assert_eq!(chunk.width(), 3);
    assert_eq!(chunk.terminal_characters.len(), 3);
}

#[test]
fn a_chunk_that_starts_mid_row_is_erased_first() {
    let mut chunk = create_character_chunk_from_str("xy", 3, 0);
    chunk.erase_first = true;
    let output = ansi_for(chunk, None);
    assert_eq!(output, "\u{1b}[1;4H\u{1b}[m\u{1b}[2Xxy");
}

#[test]
fn a_floating_pane_cut_marks_the_remaining_chunk_for_erasing() {
    let stack = FloatingPanesStack {
        layers: vec![create_pane_geom(2, 0, 2, 1)],
    };
    let mut cells = cells_of(&[("a", 1)]);
    cells.extend(family_cells());
    let chunks = stack
        .visible_character_chunks(vec![grouped_chunk(cells, 0, 0)], None)
        .unwrap();
    let starts_mid_row: Vec<bool> = chunks
        .iter()
        .filter(|chunk| chunk.x > 0)
        .map(|chunk| chunk.erase_first)
        .collect();
    assert!(!starts_mid_row.is_empty());
    assert!(starts_mid_row.iter().all(|erase| *erase));
    for chunk in &chunks {
        let output = ansi_for(chunk.clone(), None);
        assert!(!output.contains(FAMILY), "output={:?}", output);
    }
}

#[test]
fn session_serialization_writes_full_text_without_erase_or_column_moves() {
    let mut row = Row::from_columns(family_cells());
    row.may_have_groups = true;
    let row = row.canonical();
    let output = OutputBuffer::default()
        .serialize(&[row], true, None)
        .unwrap();
    assert!(output.contains(FAMILY), "output={:?}", output);
    assert!(!output.contains("\u{1b}[6X"));
    assert!(!output.contains("G"));
}

#[test]
fn a_watcher_frame_carries_cluster_texts_and_group_continuations() {
    let followed_id = 1;
    let watcher_id = 2;
    let watcher_size = Size { rows: 3, cols: 20 };
    let mut output = create_watcher_output(watcher_id, watcher_size);
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&create_test_clients(1), link_handler, None);
    let mut cells = family_cells();
    cells.extend(cells_of(&[
        ("\u{26A0}\u{FE0F}", 1),
        ("e\u{0301}", 1),
        ("\u{17D8}", 3),
        ("z", 1),
    ]));
    output
        .add_character_chunks_to_client(followed_id, vec![grouped_chunk(cells, 0, 0)], None)
        .unwrap();
    let frame = output
        .serialize_watcher_frame(followed_id, watcher_id)
        .unwrap();
    let view = zellij_utils::structured_render::decode(&frame).unwrap();
    let clusters = view.clusters();
    let (_, row) = view.rows().find(|(record, _)| record.y == 0).unwrap();
    let continuation: Vec<bool> = row.iter().map(|c| c.is_group_continuation()).collect();
    assert_eq!(
        continuation[..12].to_vec(),
        vec![false, false, true, false, true, false, false, false, false, false, false, false]
    );
    assert_eq!(row[0].text(&clusters), "\u{1F468}\u{200D}");
    assert_eq!(row[2].text(&clusters), "\u{1F469}\u{200D}");
    assert_eq!(row[4].text(&clusters), "\u{1F467}");
    assert_eq!(row[6].text(&clusters), "\u{26A0}");
    assert_eq!(row[7].text(&clusters), "e\u{0301}");
    assert_eq!(row[8].width, 3);
    assert_eq!(row[11].text(&clusters), "z");
    let screen = watcher_text(&frame, watcher_size.cols, watcher_size.rows);
    assert!(screen[0].starts_with(&format!(
        "\u{1F468}\u{200D} \u{1F469}\u{200D} \u{1F467} \u{26A0}e\u{0301}\u{17D8}  z"
    )));
}

#[test]
fn a_frame_without_clusters_has_no_cluster_record() {
    let followed_id = 1;
    let watcher_id = 2;
    let mut output = create_watcher_output(watcher_id, Size { rows: 3, cols: 20 });
    let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
    output.add_clients(&create_test_clients(1), link_handler, None);
    output
        .add_character_chunks_to_client(
            followed_id,
            vec![create_character_chunk_from_str("plain", 0, 0)],
            None,
        )
        .unwrap();
    let frame = output
        .serialize_watcher_frame(followed_id, watcher_id)
        .unwrap();
    let view = zellij_utils::structured_render::decode(&frame).unwrap();
    assert!(view.clusters().is_empty());
}

#[test]
fn graphics_media_files_are_private_and_never_reuse_an_existing_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("media");
    super::super::write_private_media(&path, b"pixels").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"pixels");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "mode {:o}", mode);
    }
    assert!(super::super::write_private_media(&path, b"other").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"pixels");
}

mod pane_palette {
    use super::*;
    use crate::panes::terminal_character::{CharacterStyles, NamedColor, DEFAULT_STYLES};
    use zellij_utils::structured_render::WireColor;

    const GRUVBOX_RED: (u8, u8, u8) = (204, 36, 29);

    fn palette_with_red() -> [Option<AnsiCode>; 256] {
        let mut palette = [None; 256];
        palette[1] = Some(AnsiCode::RgbCode(GRUVBOX_RED));
        palette
    }

    fn chunk(
        character: char,
        x: usize,
        styles: CharacterStyles,
        palette: Option<[Option<AnsiCode>; 256]>,
    ) -> CharacterChunk {
        let mut chunk = CharacterChunk::new(
            vec![TerminalCharacter::new_styled(character, styles.into())],
            x,
            0,
        );
        chunk.add_changed_colors(palette);
        chunk
    }

    fn render_chunks(chunks: Vec<CharacterChunk>) -> String {
        let mut output = create_test_output();
        let client_ids = create_test_clients(1);
        let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
        output.add_clients(&client_ids, link_handler, None);
        output
            .add_character_chunks_to_client(1, chunks, None)
            .unwrap();
        output
            .serialize()
            .unwrap()
            .get(&1)
            .unwrap()
            .ansi()
            .to_owned()
    }

    fn render_ansi(styles: CharacterStyles) -> String {
        render_chunks(vec![chunk('x', 0, styles, Some(palette_with_red()))])
    }

    #[test]
    fn basic_colors_use_the_pane_palette() {
        let red = Some(AnsiCode::NamedColor(NamedColor::Red));
        let fg = render_ansi(DEFAULT_STYLES.foreground(red));
        assert!(fg.contains("\u{1b}[38;2;204;36;29m"), "{:?}", fg);
        let bg = render_ansi(DEFAULT_STYLES.background(red));
        assert!(bg.contains("\u{1b}[48;2;204;36;29m"), "{:?}", bg);
    }

    #[test]
    fn the_pane_palette_does_not_leak_into_the_next_pane() {
        let red = DEFAULT_STYLES.foreground(Some(AnsiCode::NamedColor(NamedColor::Red)));
        let ansi = render_chunks(vec![
            chunk('a', 0, red, Some(palette_with_red())),
            chunk('b', 1, red, None),
        ]);
        let themed_at = ansi.find("\u{1b}[38;2;204;36;29ma").expect(&ansi);
        let plain_at = ansi.find("\u{1b}[31mb").expect(&ansi);
        assert!(themed_at < plain_at, "{:?}", ansi);
    }

    #[test]
    fn basic_colors_the_pane_did_not_set_stay_basic() {
        let green = Some(AnsiCode::NamedColor(NamedColor::Green));
        let fg = render_ansi(DEFAULT_STYLES.foreground(green));
        assert!(fg.contains("\u{1b}[32m"), "{:?}", fg);
    }

    #[test]
    fn indexed_underline_color_uses_the_pane_palette() {
        let styles = DEFAULT_STYLES
            .enable_styled_underlines(true)
            .underline_color(Some(AnsiCode::ColorIndex(1)));
        let ansi = render_ansi(styles);
        assert!(ansi.contains("\u{1b}[58:2::204:36:29m"), "{:?}", ansi);
    }

    #[test]
    fn wire_frames_use_the_pane_palette() {
        let watcher_id = 2;
        let mut output = create_watcher_output(watcher_id, Size { rows: 1, cols: 4 });
        let link_handler = Rc::new(RefCell::new(LinkHandler::new()));
        output.add_clients(&create_test_clients(1), link_handler, None);
        let red = Some(AnsiCode::NamedColor(NamedColor::Red));
        let styles = DEFAULT_STYLES
            .enable_styled_underlines(true)
            .foreground(red)
            .background(red)
            .underline_color(Some(AnsiCode::ColorIndex(1)));
        output
            .add_character_chunks_to_client(
                1,
                vec![chunk('x', 0, styles, Some(palette_with_red()))],
                None,
            )
            .unwrap();
        let frame = output.serialize_watcher_frame(1, watcher_id).unwrap();
        let view = zellij_utils::structured_render::decode(&frame).unwrap();
        let (_, cells) = view.rows().next().expect("one row");
        let (r, g, b) = GRUVBOX_RED;
        let rgb = WireColor::Rgb(r, g, b).pack();
        assert_eq!(
            (cells[0].fg, cells[0].bg, cells[0].underline_color),
            (rgb, rgb, rgb)
        );
    }

    #[test]
    fn highlights_keep_zellijs_theme_colors() {
        let red = DEFAULT_STYLES.foreground(Some(AnsiCode::NamedColor(NamedColor::Red)));
        let mut chunk = chunk('x', 0, red, Some(palette_with_red()));
        let mut selection = crate::panes::Selection::default();
        selection.start(zellij_utils::position::Position::new(0, 0));
        selection.end(zellij_utils::position::Position::new(0, 1));
        chunk.add_selection_and_colors(
            super::super::super::HighlightSelection {
                selection,
                bg: Some(AnsiCode::ColorIndex(1)),
                fg: None,
                bold: false,
                italic: false,
                underline: false,
                layer: zellij_utils::data::HighlightLayer::ActionFeedback,
            },
            0,
            0,
        );
        let ansi = render_chunks(vec![chunk]);
        assert!(ansi.contains("\u{1b}[48;5;1m"), "{:?}", ansi);
        assert!(ansi.contains("\u{1b}[38;2;204;36;29m"), "{:?}", ansi);
    }
}
