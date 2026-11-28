use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::text::font::FaceRequest;
#[cfg(test)]
use crate::text::font::FaceStyle;

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
mod scan;

#[cfg(not(any(target_os = "macos", windows)))]
use fontconfig::Fontconfig as Backend;
#[cfg(any(target_os = "macos", windows))]
use scan::Scanner as Backend;

static BACKEND: OnceLock<Option<Mutex<Backend>>> = OnceLock::new();

#[derive(Clone, Copy)]
pub struct Discovery(&'static Mutex<Backend>);

impl Discovery {
    pub fn open() -> Option<Self> {
        BACKEND.get_or_init(Backend::load).as_ref().map(Discovery)
    }

    pub fn match_codepoint(
        &self,
        request: impl Into<FaceRequest>,
        character: char,
    ) -> Option<(PathBuf, u32)> {
        let request = request.into();
        match self.0.lock() {
            Ok(backend) => backend.match_codepoint(request, character),
            Err(_) => {
                report!("the font discovery mutex was poisoned");
                None
            },
        }
    }

    pub fn match_family(
        &self,
        family: &str,
        request: impl Into<FaceRequest>,
    ) -> Option<(PathBuf, u32)> {
        let request = request.into();
        match self.0.lock() {
            Ok(backend) => backend.match_family(family, request),
            Err(_) => {
                report!("the font discovery mutex was poisoned");
                None
            },
        }
    }

    pub fn refresh(&self) {
        #[cfg(not(any(target_os = "macos", windows)))]
        match self.0.lock() {
            Ok(mut backend) => backend.refresh(),
            Err(_) => report!("the font discovery mutex was poisoned"),
        }
    }

    pub fn match_emoji(&self, character: char) -> Option<(PathBuf, u32)> {
        match self.0.lock() {
            Ok(backend) => backend.match_emoji(character),
            Err(_) => {
                report!("the font discovery mutex was poisoned");
                None
            },
        }
    }

    pub fn monospace_families(&self) -> Vec<String> {
        match self.0.lock() {
            Ok(backend) => backend.monospace_families(),
            Err(_) => {
                report!("the font discovery mutex was poisoned");
                Vec::new()
            },
        }
    }

    #[cfg(test)]
    pub fn synthetic(directory: &std::path::Path) -> Option<Self> {
        Backend::synthetic(directory)
            .map(|backend| Discovery(Box::leak(Box::new(Mutex::new(backend)))))
    }
}

// fontconfig is opened at runtime rather than linked, so the terminal still starts (on its
// embedded fonts) where libfontconfig is missing. That is why this module calls C through
// raw function pointers and needs `unsafe` throughout.
#[cfg(not(any(target_os = "macos", windows)))]
mod fontconfig {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::path::PathBuf;
    use std::sync::Mutex;

    use crate::text::font::FaceRequest;

    fn library_name() -> Option<&'static str> {
        cfg!(target_os = "linux").then_some("libfontconfig.so.1")
    }

    const FC_MATCH_PATTERN: c_int = 0;
    const FC_RESULT_MATCH: c_int = 0;
    const FC_WEIGHTS: [(u16, c_int); 11] = [
        (100, 0),
        (200, 40),
        (300, 50),
        (350, 55),
        (380, 75),
        (400, 80),
        (500, 100),
        (600, 180),
        (700, 200),
        (800, 205),
        (900, 210),
    ];

    pub(super) fn fontconfig_weight(weight: u16) -> c_int {
        let weight = weight.clamp(FC_WEIGHTS[0].0, FC_WEIGHTS[FC_WEIGHTS.len() - 1].0);
        for pair in FC_WEIGHTS.windows(2) {
            let ((low, low_fc), (high, high_fc)) = (pair[0], pair[1]);
            if weight <= high {
                let span = (high - low) as f32;
                let along = (weight - low) as f32 / span;
                return (low_fc as f32 + along * (high_fc - low_fc) as f32).round() as c_int;
            }
        }
        FC_WEIGHTS[FC_WEIGHTS.len() - 1].1
    }
    const FC_SLANT_ROMAN: c_int = 0;
    const FC_SLANT_ITALIC: c_int = 100;

    const FAMILY: &[u8] = b"family\0";
    const WEIGHT: &[u8] = b"weight\0";
    const SLANT: &[u8] = b"slant\0";
    const CHARSET: &[u8] = b"charset\0";
    const FILE: &[u8] = b"file\0";
    const INDEX: &[u8] = b"index\0";
    const MONOSPACE: &[u8] = b"monospace\0";
    const EMOJI: &[u8] = b"emoji\0";
    const COLOR: &[u8] = b"color\0";
    const FC_TRUE: c_int = 1;
    const SPACING: &[u8] = b"spacing\0";
    const FC_DUAL: c_int = 90;
    const FC_MONO: c_int = 100;
    const FC_CHARCELL: c_int = 110;

    const MAX_FAMILY_NAMES: c_int = 8;

    type Config = c_void;
    type Pattern = c_void;
    type CharSet = c_void;
    type ObjectSet = c_void;

    #[repr(C)]
    struct FontSet {
        nfont: c_int,
        sfont: c_int,
        fonts: *mut *mut Pattern,
    }

    struct Api {
        init_load_config_and_fonts: unsafe extern "C" fn() -> *mut Config,
        config_up_to_date: unsafe extern "C" fn(*mut Config) -> c_int,
        config_destroy: unsafe extern "C" fn(*mut Config),
        pattern_create: unsafe extern "C" fn() -> *mut Pattern,
        pattern_destroy: unsafe extern "C" fn(*mut Pattern),
        pattern_add_string: unsafe extern "C" fn(*mut Pattern, *const c_char, *const u8) -> c_int,
        pattern_add_integer: unsafe extern "C" fn(*mut Pattern, *const c_char, c_int) -> c_int,
        pattern_add_bool: unsafe extern "C" fn(*mut Pattern, *const c_char, c_int) -> c_int,
        pattern_add_charset:
            unsafe extern "C" fn(*mut Pattern, *const c_char, *const CharSet) -> c_int,
        pattern_get_string:
            unsafe extern "C" fn(*const Pattern, *const c_char, c_int, *mut *mut u8) -> c_int,
        pattern_get_integer:
            unsafe extern "C" fn(*const Pattern, *const c_char, c_int, *mut c_int) -> c_int,
        pattern_get_charset:
            unsafe extern "C" fn(*const Pattern, *const c_char, c_int, *mut *mut CharSet) -> c_int,
        charset_create: unsafe extern "C" fn() -> *mut CharSet,
        charset_destroy: unsafe extern "C" fn(*mut CharSet),
        charset_add_char: unsafe extern "C" fn(*mut CharSet, u32) -> c_int,
        charset_has_char: unsafe extern "C" fn(*const CharSet, u32) -> c_int,
        config_substitute: unsafe extern "C" fn(*mut Config, *mut Pattern, c_int) -> c_int,
        default_substitute: unsafe extern "C" fn(*mut Pattern),
        font_match: unsafe extern "C" fn(*mut Config, *mut Pattern, *mut c_int) -> *mut Pattern,
        font_sort: unsafe extern "C" fn(
            *mut Config,
            *mut Pattern,
            c_int,
            *mut *mut CharSet,
            *mut c_int,
        ) -> *mut FontSet,
        object_set_create: unsafe extern "C" fn() -> *mut ObjectSet,
        object_set_add: unsafe extern "C" fn(*mut ObjectSet, *const c_char) -> c_int,
        object_set_destroy: unsafe extern "C" fn(*mut ObjectSet),
        font_list: unsafe extern "C" fn(*mut Config, *mut Pattern, *mut ObjectSet) -> *mut FontSet,
        font_set_destroy: unsafe extern "C" fn(*mut FontSet),
        _library: libloading::Library,
    }

    pub(super) struct Fontconfig {
        api: Api,
        config: *mut Config,
    }

    unsafe impl Send for Fontconfig {}

    impl Fontconfig {
        pub(super) fn load() -> Option<Mutex<Self>> {
            if !crate::platform::static_build::LOADS_SYSTEM_LIBRARIES {
                return None;
            }
            let Some(library) = library_name() else {
                report!(
                    "system font discovery has no backend on this platform; \
                     falling back to the embedded fonts"
                );
                return None;
            };
            Self::load_from(library)
        }

        pub(super) fn load_from(library: &str) -> Option<Mutex<Self>> {
            let api = match unsafe { load(library) } {
                Ok(api) => api,
                Err(e) => {
                    report!(
                        "system font discovery is unavailable ({}); \
                         falling back to the embedded fonts",
                        e
                    );
                    return None;
                },
            };

            let config = unsafe { (api.init_load_config_and_fonts)() };
            if config.is_null() {
                report!("fontconfig produced no configuration");
                return None;
            }

            Some(Mutex::new(Self { api, config }))
        }

        pub(super) fn refresh(&mut self) {
            unsafe {
                if (self.api.config_up_to_date)(self.config) != 0 {
                    return;
                }
                let config = (self.api.init_load_config_and_fonts)();
                if config.is_null() {
                    report!("fontconfig could not reload the installed fonts");
                    return;
                }
                (self.api.config_destroy)(self.config);
                self.config = config;
            }
        }

        #[cfg(test)]
        pub(super) fn synthetic(directory: &std::path::Path) -> Option<Self> {
            type ConfigCreate = unsafe extern "C" fn() -> *mut Config;
            type AddFontDir = unsafe extern "C" fn(*mut Config, *const u8) -> c_int;
            let api = unsafe { load(library_name()?) }.ok()?;
            let extra = unsafe { libloading::Library::new(library_name()?) }.ok()?;
            let config_create: ConfigCreate = *unsafe { extra.get(b"FcConfigCreate\0") }.ok()?;
            let add_font_dir: AddFontDir =
                *unsafe { extra.get(b"FcConfigAppFontAddDir\0") }.ok()?;
            let config = unsafe { config_create() };
            if config.is_null() {
                return None;
            }
            let directory = CString::new(directory.to_str()?).ok()?;
            let added = unsafe { add_font_dir(config, directory.as_ptr() as *const u8) };
            (added != 0).then_some(Self { api, config })
        }

        pub(super) fn match_codepoint(
            &self,
            request: FaceRequest,
            character: char,
        ) -> Option<(PathBuf, u32)> {
            let api = &self.api;
            unsafe {
                let charset = (api.charset_create)();
                if charset.is_null() {
                    return None;
                }
                (api.charset_add_char)(charset, character as u32);
                let pattern = self.styled_pattern(MONOSPACE.as_ptr(), request);
                if pattern.is_null() {
                    (api.charset_destroy)(charset);
                    return None;
                }
                (api.pattern_add_charset)(pattern, CHARSET.as_ptr() as *const c_char, charset);
                let found =
                    self.first_readable(pattern, true, |font| self.describe(font, character));
                (api.pattern_destroy)(pattern);
                (api.charset_destroy)(charset);
                found
            }
        }

        pub(super) fn match_emoji(&self, character: char) -> Option<(PathBuf, u32)> {
            let api = &self.api;
            unsafe {
                let charset = (api.charset_create)();
                if charset.is_null() {
                    return None;
                }
                (api.charset_add_char)(charset, character as u32);

                let pattern = (api.pattern_create)();
                if pattern.is_null() {
                    (api.charset_destroy)(charset);
                    return None;
                }
                (api.pattern_add_string)(pattern, FAMILY.as_ptr() as *const c_char, EMOJI.as_ptr());
                (api.pattern_add_bool)(pattern, COLOR.as_ptr() as *const c_char, FC_TRUE);
                (api.pattern_add_charset)(pattern, CHARSET.as_ptr() as *const c_char, charset);
                let found =
                    self.first_readable(pattern, true, |font| self.describe(font, character));
                (api.pattern_destroy)(pattern);
                (api.charset_destroy)(charset);
                found
            }
        }

        pub(super) fn match_family(
            &self,
            family: &str,
            request: FaceRequest,
        ) -> Option<(PathBuf, u32)> {
            let requested = CString::new(family).ok()?;
            unsafe {
                let pattern = self.styled_pattern(requested.as_ptr() as *const u8, request);
                if pattern.is_null() {
                    return None;
                }
                let found = self.first_readable(pattern, false, |font| {
                    if self.answers_to(font, family) {
                        self.locate(font)
                    } else {
                        None
                    }
                });
                (self.api.pattern_destroy)(pattern);
                found
            }
        }

        #[cfg(test)]
        pub(super) fn first_choice_for_family(
            &self,
            family: &str,
            request: FaceRequest,
        ) -> Option<PathBuf> {
            let requested = CString::new(family).ok()?;
            unsafe {
                self.first_choice(self.styled_pattern(requested.as_ptr() as *const u8, request))
            }
        }

        #[cfg(test)]
        pub(super) fn first_choice_for_codepoint(
            &self,
            request: FaceRequest,
            character: char,
        ) -> Option<PathBuf> {
            let api = &self.api;
            unsafe {
                let charset = (api.charset_create)();
                (api.charset_add_char)(charset, character as u32);
                let pattern = self.styled_pattern(MONOSPACE.as_ptr(), request);
                (api.pattern_add_charset)(pattern, CHARSET.as_ptr() as *const c_char, charset);
                let found = self.first_choice(pattern);
                (api.charset_destroy)(charset);
                found
            }
        }

        #[cfg(test)]
        unsafe fn first_choice(&self, pattern: *mut Pattern) -> Option<PathBuf> {
            let api = &self.api;
            if pattern.is_null() {
                return None;
            }
            (api.config_substitute)(self.config, pattern, FC_MATCH_PATTERN);
            (api.default_substitute)(pattern);
            let mut result: c_int = 0;
            let matched = (api.font_match)(self.config, pattern, &mut result);
            let found = if matched.is_null() || result != FC_RESULT_MATCH {
                None
            } else {
                self.locate(matched).map(|(path, _)| path)
            };
            if !matched.is_null() {
                (api.pattern_destroy)(matched);
            }
            (api.pattern_destroy)(pattern);
            found
        }

        unsafe fn styled_pattern(&self, family: *const u8, request: FaceRequest) -> *mut Pattern {
            let api = &self.api;
            let pattern = (api.pattern_create)();
            if pattern.is_null() {
                return pattern;
            }
            (api.pattern_add_string)(pattern, FAMILY.as_ptr() as *const c_char, family);
            (api.pattern_add_integer)(
                pattern,
                WEIGHT.as_ptr() as *const c_char,
                fontconfig_weight(request.weight),
            );
            (api.pattern_add_integer)(
                pattern,
                SLANT.as_ptr() as *const c_char,
                if request.italic {
                    FC_SLANT_ITALIC
                } else {
                    FC_SLANT_ROMAN
                },
            );
            pattern
        }

        unsafe fn first_readable(
            &self,
            pattern: *mut Pattern,
            try_best_match_first: bool,
            accept: impl Fn(*mut Pattern) -> Option<(PathBuf, u32)>,
        ) -> Option<(PathBuf, u32)> {
            let api = &self.api;
            (api.config_substitute)(self.config, pattern, FC_MATCH_PATTERN);
            (api.default_substitute)(pattern);

            let mut result: c_int = 0;
            if try_best_match_first {
                let matched = (api.font_match)(self.config, pattern, &mut result);
                let found = if matched.is_null() || result != FC_RESULT_MATCH {
                    None
                } else {
                    accept(matched).filter(|(path, _)| is_sfnt(path))
                };
                if !matched.is_null() {
                    (api.pattern_destroy)(matched);
                }
                if found.is_some() {
                    return found;
                }
            }

            let sorted =
                (api.font_sort)(self.config, pattern, 0, std::ptr::null_mut(), &mut result);
            if sorted.is_null() {
                return None;
            }
            let set = &*sorted;
            let mut found = None;
            for position in 0..set.nfont.max(0) as usize {
                let candidate = *set.fonts.add(position);
                if candidate.is_null() {
                    continue;
                }
                if let Some(located) = accept(candidate).filter(|(path, _)| is_sfnt(path)) {
                    found = Some(located);
                    break;
                }
            }
            (api.font_set_destroy)(sorted);
            found
        }

        pub(super) fn monospace_families(&self) -> Vec<String> {
            let api = &self.api;
            let mut families = Vec::new();
            unsafe {
                let pattern = (api.pattern_create)();
                if pattern.is_null() {
                    return families;
                }
                let objects = (api.object_set_create)();
                if objects.is_null() {
                    (api.pattern_destroy)(pattern);
                    return families;
                }
                (api.object_set_add)(objects, FAMILY.as_ptr() as *const c_char);
                (api.object_set_add)(objects, SPACING.as_ptr() as *const c_char);
                let listed = (api.font_list)(self.config, pattern, objects);
                if !listed.is_null() {
                    let set = &*listed;
                    for position in 0..set.nfont.max(0) as usize {
                        let font = *set.fonts.add(position);
                        let mut name: *mut u8 = std::ptr::null_mut();
                        let mut spacing = 0;
                        if !font.is_null()
                            && (api.pattern_get_integer)(
                                font,
                                SPACING.as_ptr().cast(),
                                0,
                                &mut spacing,
                            ) == FC_RESULT_MATCH
                            && (spacing == FC_DUAL
                                || spacing == FC_MONO
                                || spacing == FC_CHARCELL)
                            && (api.pattern_get_string)(
                                font,
                                FAMILY.as_ptr() as *const c_char,
                                0,
                                &mut name,
                            ) == FC_RESULT_MATCH
                            && !name.is_null()
                        {
                            if let Ok(name) = CStr::from_ptr(name as *const c_char).to_str() {
                                families.push(name.to_owned());
                            }
                        }
                    }
                    (api.font_set_destroy)(listed);
                }
                (api.object_set_destroy)(objects);
                (api.pattern_destroy)(pattern);
            }
            super::scan::sort_families(&mut families);
            families
        }

        unsafe fn answers_to(&self, matched: *mut Pattern, requested: &str) -> bool {
            let api = &self.api;
            for index in 0..MAX_FAMILY_NAMES {
                let mut name: *mut u8 = std::ptr::null_mut();
                if (api.pattern_get_string)(
                    matched,
                    FAMILY.as_ptr() as *const c_char,
                    index,
                    &mut name,
                ) != FC_RESULT_MATCH
                    || name.is_null()
                {
                    return false;
                }
                if CStr::from_ptr(name as *const c_char)
                    .to_str()
                    .is_ok_and(|name| name.eq_ignore_ascii_case(requested))
                {
                    return true;
                }
            }
            false
        }

        unsafe fn describe(
            &self,
            matched: *mut Pattern,
            character: char,
        ) -> Option<(PathBuf, u32)> {
            let api = &self.api;

            let mut covered: *mut CharSet = std::ptr::null_mut();
            if (api.pattern_get_charset)(
                matched,
                CHARSET.as_ptr() as *const c_char,
                0,
                &mut covered,
            ) == FC_RESULT_MATCH
                && !covered.is_null()
                && (api.charset_has_char)(covered, character as u32) == 0
            {
                return None;
            }

            self.locate(matched)
        }

        unsafe fn locate(&self, matched: *mut Pattern) -> Option<(PathBuf, u32)> {
            let api = &self.api;

            let mut path: *mut u8 = std::ptr::null_mut();
            if (api.pattern_get_string)(matched, FILE.as_ptr() as *const c_char, 0, &mut path)
                != FC_RESULT_MATCH
                || path.is_null()
            {
                return None;
            }
            let path = CStr::from_ptr(path as *const c_char).to_str().ok()?;

            let mut index: c_int = 0;
            if (api.pattern_get_integer)(matched, INDEX.as_ptr() as *const c_char, 0, &mut index)
                != FC_RESULT_MATCH
            {
                index = 0;
            }

            Some((PathBuf::from(path), face_index(index)))
        }
    }

    /// fontconfig packs a variable font's named instance into the upper 16
    /// bits of FC_INDEX (`instance << 16 | face`). Only the lower 16 bits
    /// address a face in the file; the weight is applied separately through
    /// the variation axes, so the instance number is dropped here.
    pub(super) fn face_index(index: c_int) -> u32 {
        (index as u32) & 0xffff
    }

    pub(super) fn is_sfnt(path: &std::path::Path) -> bool {
        use std::io::Read;
        let mut tag = [0u8; 4];
        std::fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut tag))
            .is_ok()
            && matches!(&tag, b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"ttcf")
    }

    unsafe fn load(name: &str) -> Result<Api, libloading::Error> {
        let library = libloading::Library::new(name)?;

        macro_rules! symbol {
            ($name:literal) => {
                *library.get($name)?
            };
        }

        Ok(Api {
            init_load_config_and_fonts: symbol!(b"FcInitLoadConfigAndFonts\0"),
            config_up_to_date: symbol!(b"FcConfigUptoDate\0"),
            config_destroy: symbol!(b"FcConfigDestroy\0"),
            pattern_create: symbol!(b"FcPatternCreate\0"),
            pattern_destroy: symbol!(b"FcPatternDestroy\0"),
            pattern_add_string: symbol!(b"FcPatternAddString\0"),
            pattern_add_integer: symbol!(b"FcPatternAddInteger\0"),
            pattern_add_bool: symbol!(b"FcPatternAddBool\0"),
            pattern_add_charset: symbol!(b"FcPatternAddCharSet\0"),
            pattern_get_string: symbol!(b"FcPatternGetString\0"),
            pattern_get_integer: symbol!(b"FcPatternGetInteger\0"),
            pattern_get_charset: symbol!(b"FcPatternGetCharSet\0"),
            charset_create: symbol!(b"FcCharSetCreate\0"),
            charset_destroy: symbol!(b"FcCharSetDestroy\0"),
            charset_add_char: symbol!(b"FcCharSetAddChar\0"),
            charset_has_char: symbol!(b"FcCharSetHasChar\0"),
            config_substitute: symbol!(b"FcConfigSubstitute\0"),
            default_substitute: symbol!(b"FcDefaultSubstitute\0"),
            font_match: symbol!(b"FcFontMatch\0"),
            font_sort: symbol!(b"FcFontSort\0"),
            object_set_create: symbol!(b"FcObjectSetCreate\0"),
            object_set_add: symbol!(b"FcObjectSetAdd\0"),
            object_set_destroy: symbol!(b"FcObjectSetDestroy\0"),
            font_list: symbol!(b"FcFontList\0"),
            font_set_destroy: symbol!(b"FcFontSetDestroy\0"),
            _library: library,
        })
    }
    #[cfg(test)]
    #[test]
    fn lists_dual_width_and_fixed_width_but_not_proportional_families() {
        type GetFonts = unsafe extern "C" fn(*mut Config, c_int) -> *mut FontSet;
        type FontSetAdd = unsafe extern "C" fn(*mut FontSet, *mut Pattern) -> c_int;

        let directory = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
        let Some(backend) = Fontconfig::synthetic(&directory) else {
            return;
        };
        unsafe {
            let library = &backend.api._library;
            let get_fonts: GetFonts = *library.get(b"FcConfigGetFonts\0").unwrap();
            let add: FontSetAdd = *library.get(b"FcFontSetAdd\0").unwrap();
            let fonts = get_fonts(backend.config, 1);
            assert!(!fonts.is_null());
            for (name, spacing) in [
                ("Test Dual", 90),
                ("Test Mono", 100),
                ("Test Cell", 110),
                ("Test Proportional", 0),
            ] {
                let pattern = (backend.api.pattern_create)();
                assert!(!pattern.is_null());
                let name = CString::new(name).unwrap();
                assert_ne!(
                    (backend.api.pattern_add_string)(
                        pattern,
                        FAMILY.as_ptr().cast(),
                        name.as_ptr().cast()
                    ),
                    0
                );
                assert_ne!(
                    (backend.api.pattern_add_integer)(pattern, SPACING.as_ptr().cast(), spacing),
                    0
                );
                assert_ne!(add(fonts, pattern), 0);
            }
        }
        let families = backend.monospace_families();
        for name in ["Test Dual", "Test Mono", "Test Cell"] {
            assert!(
                families.iter().any(|family| family == name),
                "missing {name}: {families:?}"
            );
        }
        assert!(!families.iter().any(|family| family == "Test Proportional"));
    }
}

#[cfg(test)]
pub fn woff_wrapped(sfnt: &[u8]) -> Vec<u8> {
    let read_u16 = |at: usize| u16::from_be_bytes([sfnt[at], sfnt[at + 1]]);
    let read_u32 = |at: usize| u32::from_be_bytes(sfnt[at..at + 4].try_into().unwrap());
    let padded = |length: usize| (length + 3) & !3;
    let tables: Vec<([u8; 4], u32, usize, usize)> = (0..read_u16(4) as usize)
        .map(|position| {
            let record = 12 + position * 16;
            (
                sfnt[record..record + 4].try_into().unwrap(),
                read_u32(record + 4),
                read_u32(record + 8) as usize,
                read_u32(record + 12) as usize,
            )
        })
        .collect();
    let sfnt_size = 12 + 16 * tables.len() + tables.iter().map(|t| padded(t.3)).sum::<usize>();
    let mut offset = 44 + 20 * tables.len();
    let mut directory = Vec::new();
    let mut data = Vec::new();
    for (tag, checksum, start, length) in &tables {
        directory.extend_from_slice(tag);
        directory.extend_from_slice(&(offset as u32).to_be_bytes());
        directory.extend_from_slice(&(*length as u32).to_be_bytes());
        directory.extend_from_slice(&(*length as u32).to_be_bytes());
        directory.extend_from_slice(&checksum.to_be_bytes());
        data.extend_from_slice(&sfnt[*start..*start + *length]);
        data.resize(data.len() + padded(*length) - *length, 0);
        offset += padded(*length);
    }
    let mut woff = Vec::new();
    woff.extend_from_slice(b"wOFF");
    woff.extend_from_slice(&sfnt[0..4]);
    woff.extend_from_slice(&(offset as u32).to_be_bytes());
    woff.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    woff.extend_from_slice(&0u16.to_be_bytes());
    woff.extend_from_slice(&(sfnt_size as u32).to_be_bytes());
    woff.extend_from_slice(&1u16.to_be_bytes());
    woff.extend_from_slice(&0u16.to_be_bytes());
    woff.extend_from_slice(&[0u8; 20]);
    woff.extend_from_slice(&directory);
    woff.extend_from_slice(&data);
    woff
}

#[cfg(test)]
pub fn a_web_font_beside_a_desktop_font(directory: &std::path::Path) {
    let fonts = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
    let regular = std::fs::read(fonts.join("IosevkaTerm-Regular.ttf")).unwrap();
    std::fs::write(
        directory.join("IosevkaTerm-Regular.woff"),
        woff_wrapped(&regular),
    )
    .unwrap();
    std::fs::copy(
        fonts.join("IosevkaTerm-Bold.ttf"),
        directory.join("IosevkaTerm-Bold.ttf"),
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROBES: [char; 6] = [
        'A',
        '\u{4f60}',
        '\u{1f600}',
        '\u{2801}',
        '\u{e000}',
        '\u{10fffd}',
    ];

    fn carries(path: &std::path::Path, index: u32, character: char) -> Option<bool> {
        let data = std::fs::read(path).ok()?;
        let font = swash::FontRef::from_index(&data, index as usize)?;
        Some(font.charmap().map(character) != 0)
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_loader_that_resolves_nothing_falls_back_to_the_embedded_fonts() {
        assert!(
            fontconfig::Fontconfig::load_from("libfontconfig-there-is-no-such-library.so.0")
                .is_none(),
            "a soname that does not resolve produced a working fontconfig"
        );

        let mut fonts =
            crate::text::font::FontStack::embedded(crate::text::font::DEFAULT_FONT_SIZE).unwrap();
        assert!(
            !fonts.has_discovery() && fonts.lookup(FaceStyle::Regular, 'A').is_some(),
            "the embedded fonts stopped covering 'A' without system discovery"
        );
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_named_instance_index_addresses_its_face_not_the_instance() {
        use fontconfig::face_index;
        assert_eq!(face_index(0), 0);
        assert_eq!(face_index(3), 3);
        // second named instance of face 0, as fontconfig reports for a variable font
        assert_eq!(face_index(2 << 16), 0);
        assert_eq!(face_index((5 << 16) | 1), 1);
        assert_eq!(face_index(0x8000_0000_u32 as std::ffi::c_int), 0);
        assert_eq!(face_index(0x8000_0001_u32 as std::ffi::c_int), 1);
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn only_files_the_font_parser_reads_are_taken_for_a_family() {
        use fontconfig::is_sfnt;
        let directory = tempfile::TempDir::new().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = directory.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        assert!(is_sfnt(&write("a.ttf", b"\x00\x01\x00\x00rest")));
        assert!(is_sfnt(&write("a.otf", b"OTTOrest")));
        assert!(is_sfnt(&write("a.ttc", b"ttcfrest")));
        assert!(!is_sfnt(&write("a.woff", b"wOFFrest")));
        assert!(!is_sfnt(&write("a.woff2", b"wOF2rest")));
        assert!(!is_sfnt(&write("short", b"OT")));
        assert!(!is_sfnt(&directory.path().join("missing.otf")));
        assert!(is_sfnt(
            &embedded_font_dir().join("IosevkaTerm-Regular.ttf")
        ));
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn web_font_discovery(directory: &std::path::Path) -> Option<Discovery> {
        a_web_font_beside_a_desktop_font(directory);
        let discovery = Discovery::synthetic(directory)?;
        let first_choice = discovery
            .0
            .lock()
            .unwrap()
            .first_choice_for_family("Iosevka Term", FaceStyle::Regular.into());
        let ranked_first = first_choice
            .as_ref()
            .and_then(|path| path.extension())
            .is_some_and(|extension| extension == "woff");
        if !ranked_first {
            eprintln!(
                "fontconfig here does not rank the web font first ({:?}); the case is untested",
                first_choice
            );
            return None;
        }
        Some(discovery)
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_family_whose_best_match_is_a_web_font_resolves_to_its_desktop_file() {
        let directory = tempfile::TempDir::new().unwrap();
        let Some(discovery) = web_font_discovery(directory.path()) else {
            return;
        };
        let (path, _) = discovery
            .match_family("Iosevka Term", FaceStyle::Regular)
            .expect("a family installed as a web font and a desktop font did not resolve");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("IosevkaTerm-Bold.ttf")
        );
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_character_whose_best_match_is_a_web_font_resolves_to_a_desktop_file() {
        let directory = tempfile::TempDir::new().unwrap();
        let Some(discovery) = web_font_discovery(directory.path()) else {
            return;
        };
        let first_choice = discovery
            .0
            .lock()
            .unwrap()
            .first_choice_for_codepoint(FaceStyle::Regular.into(), 'A');
        assert!(
            first_choice
                .as_ref()
                .and_then(|path| path.extension())
                .is_some_and(|extension| extension == "woff"),
            "fontconfig did not rank the web font first for a character: {:?}",
            first_choice
        );
        let (path, _) = discovery
            .match_codepoint(FaceStyle::Regular, 'A')
            .expect("a character carried by a desktop font did not resolve");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("IosevkaTerm-Bold.ttf")
        );
    }

    #[test]
    fn a_wrapped_web_font_is_not_read_by_the_font_parser() {
        let regular = std::fs::read(embedded_font_dir().join("IosevkaTerm-Regular.ttf")).unwrap();
        let woff = woff_wrapped(&regular);
        assert_eq!(&woff[0..4], b"wOFF");
        assert!(swash::FontRef::from_index(&regular, 0).is_some());
        assert!(swash::FontRef::from_index(&woff, 0).is_none());
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn css_weights_map_onto_the_fontconfig_scale() {
        use fontconfig::fontconfig_weight;
        assert_eq!(fontconfig_weight(100), 0);
        assert_eq!(fontconfig_weight(300), 50);
        assert_eq!(fontconfig_weight(400), 80);
        assert_eq!(fontconfig_weight(500), 100);
        assert_eq!(fontconfig_weight(700), 200);
        assert_eq!(fontconfig_weight(900), 210);
        assert_eq!(fontconfig_weight(450), 90);
        assert_eq!(fontconfig_weight(50), 0);
    }

    #[test]
    fn a_matched_font_is_a_readable_file() {
        let Some(discovery) = Discovery::open() else {
            eprintln!("fontconfig is unavailable here; discovery is untested");
            return;
        };
        let Some((path, _index)) = discovery.match_codepoint(FaceStyle::Regular, 'A') else {
            eprintln!("no installed font carries 'A'; discovery is untested");
            return;
        };
        assert!(path.is_file(), "{:?} is not a file", path);
        assert!(std::fs::read(&path).is_ok_and(|data| !data.is_empty()));
    }

    #[test]
    fn a_match_always_carries_the_codepoint_it_was_asked_for() {
        let Some(discovery) = Discovery::open() else {
            return;
        };
        for character in PROBES {
            let Some((path, index)) = discovery.match_codepoint(FaceStyle::Regular, character)
            else {
                continue;
            };
            assert_ne!(
                carries(&path, index, character),
                Some(false),
                "U+{:04X} was matched to {:?}, which does not carry it",
                character as u32,
                path
            );
        }
    }

    #[test]
    fn opening_discovery_twice_reuses_one_fontconfig() {
        let (Some(first), Some(second)) = (Discovery::open(), Discovery::open()) else {
            return;
        };
        assert!(
            std::ptr::eq(first.0, second.0),
            "fontconfig was loaded and rescanned a second time"
        );
    }

    fn embedded_font_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts")
    }

    fn synthetic() -> Option<Discovery> {
        let discovery = Discovery::synthetic(&embedded_font_dir());
        if discovery.is_none() {
            eprintln!("fontconfig is unavailable here; family selection is untested");
        }
        discovery
    }

    #[test]
    fn a_requested_family_resolves_to_a_file_carrying_that_family() {
        let Some(discovery) = synthetic() else {
            return;
        };
        let (path, index) = discovery
            .match_family("Iosevka Term", FaceStyle::Regular)
            .expect("the embedded Iosevka was not found in a config holding only it");
        assert!(path.starts_with(embedded_font_dir()), "{:?}", path);
        let data = std::fs::read(&path).unwrap();
        let font = swash::FontRef::from_index(&data, index as usize).unwrap();
        assert!(
            font.localized_strings()
                .any(|string| string.to_string().eq_ignore_ascii_case("Iosevka Term")),
            "{:?} does not name itself Iosevka Term",
            path
        );
    }

    #[test]
    fn the_installed_monospaced_families_are_listed_once_each() {
        let Some(discovery) = synthetic() else {
            return;
        };
        let families = discovery.monospace_families();
        assert_eq!(
            families
                .iter()
                .filter(|family| family.eq_ignore_ascii_case("Iosevka Term"))
                .count(),
            1,
            "{:?}",
            families
        );
    }

    #[test]
    fn the_colour_emoji_font_is_found_for_an_emoji() {
        let Some(discovery) = synthetic() else {
            return;
        };
        let (path, _) = discovery
            .match_emoji('\u{1f600}')
            .expect("the colour emoji font was not found in a config holding it");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("NotoColorEmoji.ttf")
        );
    }

    #[test]
    fn a_family_that_is_not_installed_resolves_to_nothing() {
        let Some(discovery) = synthetic() else {
            return;
        };
        assert_eq!(
            discovery.match_family("No Such Family At All", FaceStyle::Regular),
            None,
            "fontconfig's best guess was taken for the family that was asked for"
        );
    }

    #[test]
    fn a_requested_family_answers_every_style() {
        let Some(discovery) = synthetic() else {
            return;
        };
        for style in [
            FaceStyle::Regular,
            FaceStyle::Bold,
            FaceStyle::Italic,
            FaceStyle::BoldItalic,
        ] {
            assert!(
                discovery.match_family("Iosevka Term", style).is_some(),
                "{:?} did not resolve",
                style
            );
        }
    }

    #[test]
    fn every_style_is_matched_without_crashing() {
        let Some(discovery) = Discovery::open() else {
            return;
        };
        for style in [
            FaceStyle::Regular,
            FaceStyle::Bold,
            FaceStyle::Italic,
            FaceStyle::BoldItalic,
        ] {
            if let Some((path, index)) = discovery.match_codepoint(style, 'x') {
                assert_ne!(
                    carries(&path, index, 'x'),
                    Some(false),
                    "{:?} was matched to {:?}, which has no 'x'",
                    style,
                    path
                );
            }
        }
    }
}
