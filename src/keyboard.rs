use std::env;
use std::ffi::c_void;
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

impl InputSource {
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

pub struct EnglishInput {
    enabled: bool,
    switch: Option<(InputSource, InputSource)>,
}

impl EnglishInput {
    pub fn enter() -> Self {
        let mut input = Self {
            enabled: ["SSH_CONNECTION", "SSH_TTY", "CI"]
                .iter()
                .all(|key| env::var_os(key).is_none_or(|value| value.is_empty())),
            switch: None,
        };
        input.activate();
        input
    }

    pub fn activate(&mut self) {
        if !self.enabled {
            return;
        }
        if let (Some(current), Some(ascii)) = (InputSource::current(), InputSource::ascii_layout())
            && !current.matches(&ascii)
            && ascii.select()
        {
            self.switch = Some((current, ascii));
        }
    }
}

impl Drop for EnglishInput {
    fn drop(&mut self) {
        if let Some((previous, chosen)) = &self.switch
            && InputSource::current().is_some_and(|current| current.matches(chosen))
        {
            previous.select();
        }
    }
}
