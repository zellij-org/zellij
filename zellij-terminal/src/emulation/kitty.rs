use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::rc::Rc;

use base64::alphabet::STANDARD as STANDARD_ALPHABET;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::{DecodePaddingMode, Engine as _};

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD_ALPHABET,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

const MAX_CSI_PARAMS: usize = 32;
const MAX_FORWARDED: usize = 2;
const MAX_OSC_LEN: usize = 8192;
// A copy is base64 inside an OSC 52, so it needs far more room than a title
// or a notification: 4 MiB of text fits a million characters of any script,
// and the 64 bytes on top leave room for the `52;` and the selection.
const MAX_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;
const MAX_CLIPBOARD_OSC_LEN: usize = 64 + MAX_CLIPBOARD_BYTES.div_ceil(3) * 4;
const CLIPBOARD_PREFIX: &[u8] = b"52;";
const MAX_IMAGE_BYTES: usize = 104_857_600;
const SHM_DIR: &str = "/dev/shm";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterState {
    Ground,
    Esc,
    EscBracket,
    OscForward,
    OscForwardEsc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscSignal {
    Notification(NotificationChunk),
    Title(Option<String>),
    /// The copied text, and whether it targets the primary selection (`p`).
    Clipboard(String, bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationChunk {
    pub id: Option<String>,
    pub title: bool,
    pub text: String,
    pub done: bool,
}

fn notification_chunk(osc: &[u8]) -> Option<NotificationChunk> {
    if let Some(rest) = osc.strip_prefix(b"9;") {
        return Some(NotificationChunk {
            id: None,
            title: false,
            text: String::from_utf8(rest.to_vec()).ok()?,
            done: true,
        });
    }
    let rest = osc.strip_prefix(b"99;")?;
    let separator = rest.iter().position(|byte| *byte == b';')?;
    let metadata = std::str::from_utf8(&rest[..separator]).ok()?;
    let mut chunk = NotificationChunk {
        id: Some(String::new()),
        title: true,
        text: String::new(),
        done: true,
    };
    let mut encoded = false;
    for pair in metadata.split(':') {
        match pair.split_once('=') {
            Some(("i", value)) => chunk.id = Some(value.to_owned()),
            Some(("p", "title")) => chunk.title = true,
            Some(("p", "body")) => chunk.title = false,
            Some(("p", _)) => return None,
            Some(("d", value)) => chunk.done = value != "0",
            Some(("e", value)) => encoded = value == "1",
            _ => {},
        }
    }
    let payload = &rest[separator + 1..];
    let payload = match encoded {
        true => BASE64.decode(payload).ok()?,
        false => payload.to_vec(),
    };
    chunk.text = String::from_utf8(payload).ok()?;
    Some(chunk)
}

fn title_body(osc: &[u8]) -> Option<&[u8]> {
    for prefix in [b"0;".as_slice(), b"1;".as_slice(), b"2;".as_slice()] {
        if let Some(rest) = osc.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

fn clipboard_body(osc: &[u8]) -> Option<(String, bool)> {
    let rest = osc.strip_prefix(CLIPBOARD_PREFIX)?;
    let separator = rest.iter().position(|byte| *byte == b';')?;
    let encoded = &rest[separator + 1..];
    if encoded == b"?" {
        return None;
    }
    let decoded = BASE64.decode(encoded).ok()?;
    let primary = rest[..separator].contains(&b'p');
    String::from_utf8(decoded).ok().map(|text| (text, primary))
}

fn osc_signal(osc: &[u8]) -> Option<OscSignal> {
    if osc.starts_with(b"9;") || osc.starts_with(b"99;") {
        return notification_chunk(osc).map(OscSignal::Notification);
    }
    if let Some(body) = title_body(osc) {
        return match String::from_utf8(body.to_vec()) {
            Ok(title) if title.is_empty() => Some(OscSignal::Title(None)),
            Ok(title) => Some(OscSignal::Title(Some(title))),
            Err(_) => None,
        };
    }
    clipboard_body(osc).map(|(text, primary)| OscSignal::Clipboard(text, primary))
}

pub struct Forwarded {
    bytes: [u8; MAX_FORWARDED],
    len: usize,
}

impl Forwarded {
    fn of(bytes: &[u8]) -> Self {
        let mut buffer = [0u8; MAX_FORWARDED];
        buffer[..bytes.len()].copy_from_slice(bytes);
        Self {
            bytes: buffer,
            len: bytes.len(),
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

pub struct Step {
    pub bytes: Forwarded,
    pub kind: Kind,
}

impl Step {
    fn forward(bytes: &[u8]) -> Self {
        Self {
            bytes: Forwarded::of(bytes),
            kind: Kind::Forward,
        }
    }

    fn boundary(bytes: &[u8]) -> Self {
        Self {
            bytes: Forwarded::of(bytes),
            kind: Kind::Boundary,
        }
    }

    fn cleared(bytes: &[u8]) -> Self {
        Self {
            bytes: Forwarded::of(bytes),
            kind: Kind::Cleared,
        }
    }

    fn signal(bytes: &[u8], signal: OscSignal) -> Self {
        Self {
            bytes: Forwarded::of(bytes),
            kind: Kind::Signal(signal),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Forward,
    Cleared,
    Boundary,
    Signal(OscSignal),
}

pub struct ApcFilter {
    state: FilterState,
    params: Vec<u8>,
    osc: Vec<u8>,
    osc_overflowed: bool,
}

impl ApcFilter {
    pub fn new() -> Self {
        Self {
            state: FilterState::Ground,
            params: Vec::new(),
            osc: Vec::new(),
            osc_overflowed: false,
        }
    }

    pub fn advance(&mut self, byte: u8) -> Step {
        match self.state {
            FilterState::Ground => match byte {
                0x1b => {
                    self.state = FilterState::Esc;
                    Step::forward(&[])
                },
                0x00..=0x1f | 0x7f => Step::boundary(&[byte]),
                other => Step::forward(&[other]),
            },
            FilterState::Esc => match byte {
                0x1b => Step::forward(&[0x1b]),
                b'[' => {
                    self.state = FilterState::EscBracket;
                    self.params.clear();
                    Step::forward(&[0x1b, b'['])
                },
                b']' => {
                    self.state = FilterState::OscForward;
                    self.osc.clear();
                    self.osc_overflowed = false;
                    Step::forward(&[0x1b, b']'])
                },
                other => {
                    self.state = FilterState::Ground;
                    Step::boundary(&[0x1b, other])
                },
            },
            FilterState::EscBracket => self.control_sequence(byte),
            FilterState::OscForward => match byte {
                0x1b => {
                    self.state = FilterState::OscForwardEsc;
                    Step::forward(&[])
                },
                0x07 | 0x9c => {
                    self.state = FilterState::Ground;
                    self.finish_osc(&[byte])
                },
                other => {
                    self.record_osc(other);
                    Step::forward(&[other])
                },
            },
            FilterState::OscForwardEsc => match byte {
                0x1b => Step::forward(&[0x1b]),
                b'\\' => {
                    self.state = FilterState::Ground;
                    self.finish_osc(&[0x1b, b'\\'])
                },
                other => {
                    self.state = FilterState::OscForward;
                    self.record_osc(0x1b);
                    self.record_osc(other);
                    Step::forward(&[0x1b, other])
                },
            },
        }
    }

    fn record_osc(&mut self, byte: u8) {
        if self.osc.len() < self.osc_limit() {
            self.osc.push(byte);
        } else {
            self.osc_overflowed = true;
        }
    }

    fn osc_limit(&self) -> usize {
        match self.osc.starts_with(CLIPBOARD_PREFIX) {
            true => MAX_CLIPBOARD_OSC_LEN,
            false => MAX_OSC_LEN,
        }
    }

    fn finish_osc(&mut self, terminator: &[u8]) -> Step {
        let body = std::mem::take(&mut self.osc);
        let overflowed = std::mem::take(&mut self.osc_overflowed);
        if overflowed && body.starts_with(CLIPBOARD_PREFIX) {
            report!(
                "refusing a copy of more than {} bytes; the clipboard is unchanged",
                MAX_CLIPBOARD_BYTES
            );
            return Step::boundary(terminator);
        }
        match osc_signal(&body) {
            Some(signal) => Step::signal(terminator, signal),
            None => Step::boundary(terminator),
        }
    }

    fn control_sequence(&mut self, byte: u8) -> Step {
        match byte {
            0x1b => {
                self.state = FilterState::Esc;
                Step::forward(&[])
            },
            0x20..=0x3f => {
                if self.params.len() < MAX_CSI_PARAMS {
                    self.params.push(byte);
                }
                Step::forward(&[byte])
            },
            0x40..=0x7e => {
                self.state = FilterState::Ground;
                match byte {
                    b'J' if self.erases_the_display() => Step::cleared(&[byte]),
                    _ => Step::boundary(&[byte]),
                }
            },
            _ => Step::forward(&[byte]),
        }
    }

    fn erases_the_display(&self) -> bool {
        matches!(self.params.as_slice(), b"2" | b"3")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub image_id: u32,
    pub placement_id: u32,
    pub cell_x: usize,
    pub cell_y: usize,
    pub offset_x: u32,
    pub offset_y: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub z: i32,
}

struct Resident {
    image: Rc<Image>,
    revision: u64,
}

pub struct Graphics {
    images: BTreeMap<u32, Resident>,
    placements: BTreeMap<(u32, u32), Placement>,
    revisions: u64,
    stamp: u64,
}

impl Graphics {
    pub fn new() -> Self {
        Self {
            images: BTreeMap::new(),
            placements: BTreeMap::new(),
            revisions: 0,
            stamp: 0,
        }
    }

    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    pub fn image(&self, id: u32) -> Option<&Rc<Image>> {
        self.images.get(&id).map(|resident| &resident.image)
    }

    pub fn revision(&self, id: u32) -> Option<u64> {
        self.images.get(&id).map(|resident| resident.revision)
    }

    pub fn resident_ids(&self) -> Vec<u32> {
        self.images.keys().copied().collect()
    }

    pub fn placements(&self) -> impl Iterator<Item = &Placement> {
        self.placements.values()
    }

    pub fn clear(&mut self) {
        self.stamp += 1;
        self.images.clear();
        self.placements.clear();
    }

    pub fn insert_image(&mut self, id: u32, image: Image) {
        self.revisions += 1;
        self.stamp += 1;
        self.images.insert(
            id,
            Resident {
                image: Rc::new(image),
                revision: self.revisions,
            },
        );
    }

    pub fn insert_placement(&mut self, placement: Placement) {
        if !self.images.contains_key(&placement.image_id) {
            return;
        }
        self.stamp += 1;
        self.placements
            .insert((placement.image_id, placement.placement_id), placement);
    }

    pub fn remove_image(&mut self, id: u32) {
        self.stamp += 1;
        self.images.remove(&id);
        self.placements.retain(|key, _| key.0 != id);
    }

    pub fn remove_placement(&mut self, image_id: u32, placement_id: u32) {
        self.stamp += 1;
        self.placements.remove(&(image_id, placement_id));
    }
}

pub fn read_shared_media(path: &str, expected: usize) -> Option<Vec<u8>> {
    if expected > MAX_IMAGE_BYTES {
        report!("refusing a {} byte image from {:?}", expected, path);
        return None;
    }
    let path = Path::new(path);
    let inside = path.starts_with(SHM_DIR) || path.starts_with(std::env::temp_dir());
    let climbs = path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir));
    if !inside || climbs {
        report!("refusing to read graphics media from {:?}", path);
        return None;
    }
    let file = match open_without_blocking(path) {
        Ok(file) => file,
        Err(e) => {
            report!("failed to read {:?}: {}", path, e);
            return None;
        },
    };
    match file.metadata() {
        Ok(metadata) if metadata.is_file() => {},
        Ok(_) => {
            report!(
                "refusing to read graphics media from {:?}: not a file",
                path
            );
            return None;
        },
        Err(e) => {
            report!("failed to read {:?}: {}", path, e);
            return None;
        },
    }
    let mut bytes = Vec::with_capacity(expected);
    if let Err(e) = file.take(expected as u64).read_to_end(&mut bytes) {
        report!("failed to read {:?}: {}", path, e);
        return None;
    }
    if bytes.len() < expected {
        report!(
            "{:?} carries {} bytes, not the {} its record named",
            path,
            bytes.len(),
            expected
        );
        return None;
    }
    Some(bytes)
}

#[cfg(unix)]
fn open_without_blocking(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_without_blocking(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

#[cfg(test)]
pub(crate) mod test_helpers;

#[cfg(test)]
mod tests {
    use super::*;

    fn media_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("zellij-terminal-media-test")
            .tempdir_in(std::env::temp_dir())
            .unwrap()
    }

    fn osc_52(text: &str) -> Vec<u8> {
        format!("\x1b]52;c;{}\x1b\\", BASE64.encode(text)).into_bytes()
    }

    fn signals(stream: &[u8]) -> Vec<OscSignal> {
        let mut filter = ApcFilter::new();
        stream
            .iter()
            .filter_map(|byte| match filter.advance(*byte).kind {
                Kind::Signal(signal) => Some(signal),
                _ => None,
            })
            .collect()
    }

    fn copies(stream: &[u8]) -> Vec<String> {
        signals(stream)
            .into_iter()
            .filter_map(|signal| match signal {
                OscSignal::Clipboard(text, _) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn assert_copied_whole(text: &str) {
        let copies = copies(&osc_52(text));
        assert!(
            copies == [text],
            "a {} byte copy arrived as {:?} bytes",
            text.len(),
            copies.iter().map(String::len).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_copy_too_long_for_a_title_reaches_the_clipboard_whole() {
        assert_copied_whole(&"x".repeat(6141));
        assert_copied_whole(&format!("{} {}", "x".repeat(6140), "y".repeat(100)));
        assert_copied_whole(&"\u{e9}".repeat(5000));
    }

    #[test]
    fn a_copy_at_the_clipboard_limit_reaches_the_clipboard_whole() {
        assert_copied_whole(&"x".repeat(MAX_CLIPBOARD_BYTES));
    }

    #[test]
    fn a_copy_over_the_clipboard_limit_is_refused_rather_than_cut_short() {
        // Spaces, so the cut-off base64 would still decode into a shorter copy.
        let mut stream = osc_52(&" ".repeat(MAX_CLIPBOARD_BYTES + 1024));
        stream.extend(osc_52("next"));
        let copies = copies(&stream);
        assert!(
            copies == ["next"],
            "expected only the next copy, got copies of {:?} bytes",
            copies.iter().map(String::len).collect::<Vec<_>>()
        );
    }

    #[test]
    fn other_sequences_keep_the_title_sized_limit() {
        let stream = format!("\x1b]2;{}\x07", "t".repeat(MAX_OSC_LEN * 2));
        let titles: Vec<_> = signals(stream.as_bytes())
            .into_iter()
            .filter_map(|signal| match signal {
                OscSignal::Title(Some(title)) => Some(title.len()),
                _ => None,
            })
            .collect();
        assert_eq!(titles, [MAX_OSC_LEN - 2]);
    }

    #[test]
    fn shared_media_paths_that_climb_out_of_the_media_directory_are_refused() {
        let climbing = format!("{}/../etc/passwd", SHM_DIR);
        assert_eq!(read_shared_media(&climbing, 4), None);
        let climbing = std::env::temp_dir().join("..").join("etc").join("passwd");
        assert_eq!(read_shared_media(&climbing.to_string_lossy(), 4), None);
    }

    #[test]
    fn shared_media_reads_no_more_than_the_record_names() {
        let directory = media_dir();
        let path = directory.path().join("media");
        std::fs::write(&path, vec![7u8; 64]).unwrap();
        assert_eq!(
            read_shared_media(&path.to_string_lossy(), 16),
            Some(vec![7u8; 16])
        );
        assert_eq!(read_shared_media(&path.to_string_lossy(), 65), None);
    }

    #[cfg(unix)]
    #[test]
    fn shared_media_that_is_not_a_plain_file_is_refused_without_blocking() {
        let directory = media_dir();
        let fifo = directory.path().join("fifo");
        let name = std::ffi::CString::new(fifo.to_string_lossy().into_owned()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(read_shared_media(&fifo.to_string_lossy(), 4), None);
        assert_eq!(
            read_shared_media(&directory.path().to_string_lossy(), 4),
            None
        );
    }

    fn observed(stream: &[u8]) -> (Vec<u8>, usize) {
        let mut filter = ApcFilter::new();
        let mut text = Vec::new();
        let mut clears = 0usize;
        for byte in stream {
            let step = filter.advance(*byte);
            text.extend_from_slice(step.bytes.as_slice());
            if step.kind == Kind::Cleared {
                clears += 1;
            }
        }
        (text, clears)
    }

    #[test]
    fn an_erase_in_display_is_reported_without_being_consumed() {
        let (text, clears) = observed(b"a\x1b[m\x1b[2Jb");
        assert_eq!(text, b"a\x1b[m\x1b[2Jb");
        assert_eq!(clears, 1);
    }

    #[test]
    fn the_scrollback_erase_is_reported_too() {
        assert_eq!(observed(b"\x1b[3J").1, 1);
    }

    #[test]
    fn a_partial_erase_or_another_final_byte_is_not_a_display_clear() {
        for stream in [
            &b"\x1b[J"[..],
            &b"\x1b[0J"[..],
            &b"\x1b[1J"[..],
            &b"\x1b[2K"[..],
            &b"\x1b[23J"[..],
            &b"\x1b[?2J"[..],
            &b"\x1b[2;3H"[..],
        ] {
            let (text, clears) = observed(stream);
            assert_eq!(text, stream, "{:?}", stream);
            assert_eq!(clears, 0, "{:?}", stream);
        }
    }

    #[test]
    fn an_aborted_control_sequence_does_not_carry_its_parameters_forward() {
        let (text, clears) = observed(b"\x1b[2\x1b[J");
        assert_eq!(text, b"\x1b[2\x1b[J");
        assert_eq!(clears, 0);
    }

    #[test]
    fn a_control_sequence_longer_than_the_parameter_budget_is_still_forwarded() {
        let mut stream = b"\x1b[".to_vec();
        stream.extend(std::iter::repeat(b'1').take(MAX_CSI_PARAMS * 2));
        stream.extend_from_slice(b"J");
        let (text, clears) = observed(&stream);
        assert_eq!(text, stream);
        assert_eq!(clears, 0);
    }

    #[test]
    fn plain_text_passes_through_untouched() {
        let (text, _) = observed(b"hello\x1b[31mworld");
        assert_eq!(text, b"hello\x1b[31mworld");
    }

    #[test]
    fn an_escape_that_is_not_an_apc_is_forwarded_whole() {
        let (text, _) = observed(b"\x1b[2J\x1b]52;c;QQ\x1b\\");
        assert_eq!(text, b"\x1b[2J\x1b]52;c;QQ\x1b\\");
    }

    #[test]
    fn an_apc_or_a_device_control_string_is_forwarded_byte_for_byte() {
        for stream in [
            &b"a\x1b_Ga=t,i=1;QUJD\x1b\\b"[..],
            &b"\x1b_Xpayload\x1b\\"[..],
            &b"a\x1bP0;1;0q#0;2;100;0;0@\x1b\\b"[..],
            &b"\x1bPq~~~\x9cz"[..],
            &b"\x1bP+q544e\x1b\\"[..],
        ] {
            let (text, clears) = observed(stream);
            assert_eq!(
                text, stream,
                "nothing captures graphics any more; {:?} must reach the parser whole",
                stream
            );
            assert_eq!(clears, 0, "{:?}", stream);
        }
    }

    #[test]
    fn a_repeated_escape_is_not_lost() {
        let (text, _) = observed(b"\x1b\x1bA");
        assert_eq!(text, b"\x1b\x1bA");
    }

    #[test]
    fn a_control_byte_inside_a_control_sequence_is_forwarded_and_does_not_break_recognition() {
        let (text, clears) = observed(b"\x1b[2\x07J");
        assert_eq!(text, b"\x1b[2\x07J");
        assert_eq!(clears, 1);
    }

    fn steps(stream: &[u8]) -> Vec<&'static str> {
        let mut filter = ApcFilter::new();
        stream
            .iter()
            .map(|byte| match filter.advance(*byte).kind {
                Kind::Forward => "forward",
                Kind::Cleared => "cleared",
                Kind::Boundary => "boundary",
                Kind::Signal(_) => "signal",
            })
            .collect()
    }

    #[test]
    fn every_control_sequence_closes_a_run_and_printable_text_does_not() {
        assert_eq!(steps(b"ab"), vec!["forward", "forward"]);
        assert_eq!(*steps(b"\x1b[31m").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1b[s").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1b[u").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1b[?25l").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1b[2;3H").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1b7").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1b8").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1bM").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\r").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\n").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\t").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x7f").last().unwrap(), "boundary");
        assert_eq!(*steps(b"\x1b[2J").last().unwrap(), "cleared");
    }

    #[test]
    fn a_boundary_carries_its_bytes_so_the_parser_still_sees_them() {
        let (text, _) = observed(b"a\x1b[31mb\rc\x1b7d");
        assert_eq!(text, b"a\x1b[31mb\rc\x1b7d");
    }

    #[test]
    fn the_digest_separates_images_that_differ_by_one_byte() {
        let one = Image {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 4],
        };
        let other = Image {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 5],
        };
        assert_eq!(one.digest(), one.clone().digest());
        assert_ne!(one.digest(), other.digest());
    }
}
