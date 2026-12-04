use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Korean,
    English,
}

impl Language {
    pub fn detect() -> Self {
        #[cfg(target_os = "macos")]
        {
            preferred_language(macos::preferred_languages())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let values = ["LC_ALL", "LC_MESSAGES", "LANG"].map(std::env::var_os);
            environment_language(values.each_ref().map(|value| value.as_deref()))
        }
    }

    pub fn text(self, ko: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Korean => ko,
            Self::English => en,
        }
    }
}

fn language_tag(value: &str) -> Option<Language> {
    let primary = value.trim().split(['-', '_', '.', '@']).next()?;
    if primary.eq_ignore_ascii_case("ko") {
        Some(Language::Korean)
    } else if primary.eq_ignore_ascii_case("en") {
        Some(Language::English)
    } else {
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn preferred_language(languages: impl IntoIterator<Item = impl AsRef<str>>) -> Language {
    languages
        .into_iter()
        .find_map(|value| language_tag(value.as_ref()))
        .unwrap_or(Language::English)
}

#[cfg(any(not(target_os = "macos"), test))]
fn environment_language(values: [Option<&std::ffi::OsStr>; 3]) -> Language {
    values
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .and_then(std::ffi::OsStr::to_str)
        .and_then(language_tag)
        .unwrap_or(Language::English)
}

// Translate only messages authored by profile.rs. OS errors and any unknown
// messages keep their original text, without interpreting paths or user data.
pub fn display_profile_error(language: Language, error: &io::Error) -> String {
    let original = error.to_string();
    if language == Language::English || error.raw_os_error().is_some() {
        return original;
    }
    match original.as_str() {
        "HOME must be set to resolve AWS file paths." => {
            "AWS 파일 경로를 확인하려면 HOME을 설정해 주세요."
        }
        "Could not parse the AWS INI file. Check its section headers and settings." => {
            "AWS INI 파일을 읽을 수 없습니다. 섹션 헤더와 설정을 확인해 주세요."
        }
        "AWS configuration changed. Reload the profile list and try again." => {
            "AWS 설정이 변경되었습니다. 프로필 목록을 다시 읽고 시도해 주세요."
        }
        "An AWS file path is a dangling symlink." => {
            "AWS 파일 경로의 심볼릭 링크 대상이 없습니다."
        }
        "Expected a file path." => "파일 경로가 필요합니다.",
        "Expected a file name." => "파일 이름이 필요합니다.",
        "Expected an AWS file directory." => "AWS 파일의 디렉터리가 필요합니다.",
        "Expected an AWS file name." => "AWS 파일 이름이 필요합니다.",
        "An AWS lock path conflicts with a protected file." => {
            "AWS 잠금 파일 경로가 보호된 파일과 충돌합니다."
        }
        "AWS lock paths must refer to separate files." => {
            "AWS 잠금 경로는 각각 다른 파일을 가리켜야 합니다."
        }
        "AWS config and credentials must use separate files." => {
            "AWS config와 credentials는 서로 다른 파일을 사용해야 합니다."
        }
        "A profile with this name already exists." => "같은 이름의 프로필이 이미 있습니다.",
        "Renaming would disconnect this profile from its shared credentials." => {
            "이름을 변경하면 공유 credentials와 이 프로필의 연결이 끊어집니다."
        }
        "The authentication type is tied to stored credentials." => {
            "이 인증 유형은 저장된 자격 증명과 연결되어 있습니다."
        }
        "Existing credential-provider settings conflict with this authentication type." => {
            "기존 자격 증명 공급자 설정이 이 인증 유형과 충돌합니다."
        }
        "An AWS account ID must contain exactly 12 digits." => {
            "AWS 계정 ID는 숫자 12자리여야 합니다."
        }
        "Enter a valid SSO role name." => "올바른 SSO 역할 이름을 입력해 주세요.",
        "SSO session not found." => "SSO 세션을 찾을 수 없습니다.",
        "An SSO session with this name already exists." => "같은 이름의 SSO 세션이 이미 있습니다.",
        "A setting in shared credentials takes precedence over this edit." => {
            "공유 credentials의 설정이 이 변경 사항보다 우선합니다."
        }
        "Profile not found." => "프로필을 찾을 수 없습니다.",
        "This config section contains credentials. Renaming or removing it would affect those credentials." => {
            "이 config 섹션에는 자격 증명이 있습니다. 이름을 변경하거나 삭제하면 해당 자격 증명에 영향을 줍니다."
        }
        "Another profile uses this name as its source_profile." => {
            "다른 프로필이 이 이름을 source_profile로 사용하고 있습니다."
        }
        "Enter a valid name." => "올바른 이름을 입력해 주세요.",
        "Names cannot contain square brackets." => "이름에는 대괄호를 사용할 수 없습니다.",
        "Enter a region using lowercase letters, digits, and hyphens." => {
            "리전은 영문 소문자, 숫자, 하이픈으로 입력해 주세요."
        }
        "Enter an HTTPS SSO start URL without credentials, query, or fragment." => {
            "자격 증명, 쿼리, 프래그먼트가 없는 HTTPS SSO Start URL을 입력해 주세요."
        }
        "Enter a valid HTTPS SSO start URL." => "올바른 HTTPS SSO Start URL을 입력해 주세요.",
        "A managed setting spans multiple lines. Edit that setting in the AWS config file." => {
            "관리 대상 설정이 여러 줄에 걸쳐 있습니다. AWS config 파일에서 해당 설정을 수정해 주세요."
        }
        _ => return original,
    }
    .to_owned()
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    #[repr(C)]
    struct CFRange {
        location: isize,
        length: isize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *mut c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFGetTypeID(value: *const c_void) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFStringGetLength(string: *const c_void) -> isize;
        fn CFStringGetCharacters(string: *const c_void, range: CFRange, buffer: *mut u16);
        fn CFRelease(value: *const c_void);
    }

    struct PreferredLanguages(NonNull<c_void>);

    impl Drop for PreferredLanguages {
        fn drop(&mut self) {
            // Copy gives us an owned array; its language strings are borrowed.
            unsafe { CFRelease(self.0.as_ptr()) };
        }
    }

    pub(super) fn preferred_languages() -> Vec<String> {
        // This reads Language & Region preferences without changing them.
        let Some(array) = NonNull::new(unsafe { CFLocaleCopyPreferredLanguages() }) else {
            return Vec::new();
        };
        let array = PreferredLanguages(array);
        let mut languages = Vec::new();
        // SAFETY: the owned reference is a CFArray of CFString language IDs.
        // Values stay alive while array is in scope, and ranges are checked.
        unsafe {
            for index in 0..CFArrayGetCount(array.0.as_ptr()) {
                let value = CFArrayGetValueAtIndex(array.0.as_ptr(), index);
                if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
                    continue;
                }
                let length = CFStringGetLength(value);
                // Language IDs are short; reject anomalous values before allocating.
                if !(1..=4096).contains(&length) {
                    continue;
                }
                let mut buffer = vec![0; length as usize];
                CFStringGetCharacters(
                    value,
                    CFRange {
                        location: 0,
                        length,
                    },
                    buffer.as_mut_ptr(),
                );
                if let Ok(language) = String::from_utf16(&buffer) {
                    languages.push(language);
                }
            }
        }
        languages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(values: [Option<&str>; 3]) -> Language {
        environment_language(values.map(|value| value.map(std::ffi::OsStr::new)))
    }

    #[test]
    fn recognizes_supported_language_tags_and_locale_suffixes() {
        for value in ["ko", "ko-KR", "KO_hang_KR", "Ko_KR.UTF-8", "ko_KR@variant"] {
            assert_eq!(language_tag(value), Some(Language::Korean), "{value}");
        }
        for value in ["en", "EN-us", "en_Latn_GB", "en_US.UTF-8", "en_US@variant"] {
            assert_eq!(language_tag(value), Some(Language::English), "{value}");
        }
        for value in ["", "ja-JP", "english", "korean", "C", "POSIX", "ko/invalid"] {
            assert_eq!(language_tag(value), None, "{value}");
        }
    }

    #[test]
    fn selects_first_supported_system_preference_or_english() {
        assert_eq!(
            preferred_language(["ja-JP", "ko-KR", "en-US"]),
            Language::Korean
        );
        assert_eq!(preferred_language(["en-US", "ko-KR"]), Language::English);
        assert_eq!(
            preferred_language(["ko-Hang-KR", "en-US"]),
            Language::Korean
        );
        assert_eq!(preferred_language(["ja-JP", "fr-FR"]), Language::English);
        assert_eq!(preferred_language(Vec::<String>::new()), Language::English);
    }

    #[test]
    fn respects_nonempty_environment_precedence_and_english_fallback() {
        assert_eq!(
            environment([Some("en_US"), Some("ko_KR"), Some("ko")]),
            Language::English
        );
        assert_eq!(
            environment([Some(""), Some("ko_KR.UTF-8"), Some("en")]),
            Language::Korean
        );
        assert_eq!(
            environment([None, Some(""), Some("KO_kr")]),
            Language::Korean
        );
        for value in ["C", "C.UTF-8", "POSIX", "ja_JP"] {
            assert_eq!(
                environment([Some(value), Some("ko"), Some("ko")]),
                Language::English
            );
        }
        assert_eq!(environment([None, None, None]), Language::English);
    }

    #[cfg(unix)]
    #[test]
    fn invalid_unicode_environment_value_still_takes_precedence() {
        use std::ffi::{OsStr, OsString};
        use std::os::unix::ffi::OsStringExt;

        let invalid = OsString::from_vec(vec![0xff]);
        assert_eq!(
            environment_language([Some(&invalid), Some(OsStr::new("ko_KR")), None]),
            Language::English
        );
        assert_eq!(
            environment_language([None, Some(&invalid), Some(OsStr::new("ko_KR"))]),
            Language::English
        );
    }

    #[test]
    fn translates_known_profile_errors_without_rewriting_external_text() {
        let error = io::Error::other("Profile not found.");
        assert_eq!(
            display_profile_error(Language::Korean, &error),
            "프로필을 찾을 수 없습니다."
        );
        assert_eq!(
            display_profile_error(Language::English, &error),
            error.to_string()
        );
        for error in [
            io::Error::from_raw_os_error(2),
            io::Error::other("external message: user-profile"),
        ] {
            assert_eq!(
                display_profile_error(Language::Korean, &error),
                error.to_string()
            );
        }
    }
}
