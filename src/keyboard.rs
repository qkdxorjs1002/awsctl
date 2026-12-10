use std::env;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::NonNull;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: *const c_void;
    fn TISCopyCurrentKeyboardInputSource() -> *mut c_void;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const c_void;
    fn TISSelectInputSource(source: *mut c_void) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFEqual(first: *const c_void, second: *const c_void) -> u8;
    fn CFRelease(object: *const c_void);
}

struct InputSource(NonNull<c_void>);

impl KeyboardSource for InputSource {
    fn current() -> Option<Self> {
        // Copy returns an owned Core Foundation reference or null.
        NonNull::new(unsafe { TISCopyCurrentKeyboardInputSource() }).map(Self)
    }

    fn ascii_layout() -> Option<Self> {
        NonNull::new(unsafe { TISCopyCurrentASCIICapableKeyboardLayoutInputSource() }).map(Self)
    }

    fn matches(&self, other: &Self) -> bool {
        if self.0 == other.0 {
            return true;
        }
        // The ID properties are borrowed from the two retained input sources.
        unsafe {
            let key = kTISPropertyInputSourceID;
            let first = TISGetInputSourceProperty(self.0.as_ptr(), key);
            let second = TISGetInputSourceProperty(other.0.as_ptr(), key);
            !first.is_null() && !second.is_null() && CFEqual(first, second) != 0
        }
    }

    fn select(&self) -> bool {
        unsafe { TISSelectInputSource(self.0.as_ptr()) == 0 }
    }
}

impl Drop for InputSource {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend(receiver: *mut c_void, selector: *const c_void) -> *mut c_void;
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

fn terminal_bundle() -> Option<CString> {
    match env::var("TERM_PROGRAM").ok().as_deref() {
        Some("iTerm.app") => Some(c"com.googlecode.iterm2".to_owned()),
        Some("Apple_Terminal") => Some(c"com.apple.Terminal".to_owned()),
        _ => None,
    }
}

fn terminal_is_foreground(expected: &CStr) -> bool {
    // SAFETY: These AppKit methods run on the application thread, take no
    // explicit arguments, and return objects or a borrowed UTF-8 pointer.
    // The pointer is consumed before releasing the autorelease pool.
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let message =
            |receiver, name: &CStr| objc_msgSend(receiver, sel_registerName(name.as_ptr()));
        let workspace = message(objc_getClass(c"NSWorkspace".as_ptr()), c"sharedWorkspace");
        let app = message(workspace, c"frontmostApplication");
        let bundle = message(app, c"bundleIdentifier");
        let bytes = message(bundle, c"UTF8String").cast::<c_char>();
        let foreground = !bytes.is_null() && CStr::from_ptr(bytes) == expected;
        objc_autoreleasePoolPop(pool);
        foreground
    }
}

trait KeyboardSource: Sized {
    fn current() -> Option<Self>;
    fn ascii_layout() -> Option<Self>;
    fn matches(&self, other: &Self) -> bool;
    fn select(&self) -> bool;
}

struct SourceOverride<S>(Option<(S, S)>);

impl<S: KeyboardSource> SourceOverride<S> {
    fn enforce(&mut self) {
        let Some(current) = S::current() else { return };
        if let Some((_, chosen)) = &self.0 {
            if !current.matches(chosen) {
                chosen.select();
            }
        } else if let Some(ascii) = S::ascii_layout()
            && !current.matches(&ascii)
            && ascii.select()
        {
            self.0 = Some((current, ascii));
        }
    }

    fn release(&mut self) {
        if let Some((previous, chosen)) = self.0.take()
            && S::current().is_some_and(|current| current.matches(&chosen))
        {
            previous.select();
        }
    }

    fn resumed(&mut self) {
        if let Some((_, chosen)) = &self.0
            && S::current().is_some_and(|current| !current.matches(chosen))
        {
            self.0 = None;
        }
    }
}

pub struct EnglishInput {
    enabled: bool,
    bundle: Option<CString>,
    terminal_focused: Option<bool>,
    was_foreground: bool,
    source: SourceOverride<InputSource>,
}

impl EnglishInput {
    pub fn enter() -> Self {
        let mut input = Self {
            enabled: ["SSH_CONNECTION", "SSH_TTY", "CI"]
                .iter()
                .all(|key| env::var_os(key).is_none_or(|value| value.is_empty())),
            bundle: terminal_bundle(),
            terminal_focused: None,
            was_foreground: false,
            source: SourceOverride(None),
        };
        input.refresh(false);
        input
    }

    pub fn refresh(&mut self, text_focused: bool) {
        self.sync(text_focused, false);
    }

    pub fn input(&mut self, text_focused: bool) {
        self.sync(text_focused, true);
    }

    pub fn focus_changed(&mut self, focused: bool, text_focused: bool) {
        self.terminal_focused = Some(focused);
        self.refresh(text_focused);
    }

    fn foreground(&self, from_input: bool) -> bool {
        self.enabled
            && self.terminal_focused != Some(false)
            && self.bundle.as_deref().map_or(
                from_input || self.terminal_focused == Some(true),
                terminal_is_foreground,
            )
    }

    fn sync(&mut self, text_focused: bool, from_input: bool) {
        if !self.foreground(from_input) {
            // With no focus reporting, waiting for a key on an unknown
            // terminal is not itself evidence of a focus loss.
            if self.terminal_focused == Some(false) || self.bundle.is_some() {
                self.was_foreground = false;
            }
            return;
        }
        if !self.was_foreground {
            self.source.resumed();
            self.was_foreground = true;
        }
        if text_focused {
            self.source.release();
        } else {
            self.source.enforce();
        }
    }
}

impl Drop for EnglishInput {
    fn drop(&mut self) {
        if self.foreground(self.was_foreground) {
            self.source.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Layout {
        English,
        Korean,
        Japanese,
    }

    thread_local! {
        static CURRENT: Cell<Layout> = const { Cell::new(Layout::Korean) };
    }

    impl KeyboardSource for Layout {
        fn current() -> Option<Self> {
            Some(CURRENT.get())
        }

        fn ascii_layout() -> Option<Self> {
            Some(Self::English)
        }

        fn matches(&self, other: &Self) -> bool {
            self == other
        }

        fn select(&self) -> bool {
            CURRENT.set(*self);
            true
        }
    }

    #[test]
    fn reasserting_english_does_not_replace_the_original_layout() {
        let mut source = SourceOverride::<Layout>(None);
        Layout::Korean.select();
        source.enforce();
        assert!(CURRENT.get() == Layout::English);
        Layout::Japanese.select();
        source.enforce();
        assert!(CURRENT.get() == Layout::English);
        source.release();
        assert!(CURRENT.get() == Layout::Korean);
    }

    #[test]
    fn user_layout_changed_away_from_the_ui_becomes_the_next_restore_target() {
        let mut source = SourceOverride::<Layout>(None);
        Layout::Korean.select();
        source.enforce();
        Layout::Japanese.select();
        source.resumed();
        source.enforce();
        assert!(CURRENT.get() == Layout::English);
        source.release();
        assert!(CURRENT.get() == Layout::Japanese);
    }

    #[test]
    fn releasing_leaves_a_user_selected_layout_in_place() {
        let mut source = SourceOverride::<Layout>(None);
        Layout::Korean.select();
        source.enforce();
        Layout::Japanese.select();
        source.release();
        assert!(CURRENT.get() == Layout::Japanese);
    }
}
