//! Built-in strings. Each language has one file with every message, so a
//! missing translation does not compile.

/// The strings of one language. Counted messages list their plural forms
/// separated by `|`, in the order of `Lang::plural`, or one that always fits.
macro_rules! catalog {
    ($($name:ident => $text:literal;)*) => {
        use super::Msg;

        pub fn tr(msg: Msg) -> &'static str {
            match msg {
                $(Msg::$name => $text,)*
            }
        }
    };
}

mod ar;
mod bn;
mod en;
mod es;
mod fr;
mod hi;
mod id;
mod pt;
mod ru;
mod tr;
mod ur;
mod zh;

macro_rules! languages {
    ($($lang:ident => $module:ident, $code:literal, $name:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Lang { $($lang),* }

        impl Lang {
            /// In the order of the settings menu.
            pub const ALL: &[Lang] = &[$(Lang::$lang),*];

            /// Language code in settings and locale names.
            pub fn code(self) -> &'static str {
                match self { $(Lang::$lang => $code),* }
            }

            /// The language's own name.
            pub fn name(self) -> &'static str {
                match self { $(Lang::$lang => $name),* }
            }
        }

        pub fn tr(lang: Lang, msg: Msg) -> &'static str {
            match lang { $(Lang::$lang => $module::tr(msg)),* }
        }
    };
}

languages! {
    Id => id, "id", "Bahasa Indonesia";
    En => en, "en", "English";
    Es => es, "es", "Español";
    Fr => fr, "fr", "Français";
    Pt => pt, "pt", "Português (Brasil)";
    Tr => tr, "tr", "Türkçe";
    Ru => ru, "ru", "Русский";
    Ar => ar, "ar", "العربية";
    Ur => ur, "ur", "اردو";
    Hi => hi, "hi", "हिन्दी";
    Bn => bn, "bn", "বাংলা";
    Zh => zh, "zh", "简体中文";
}

impl Lang {
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|lang| lang.code().eq_ignore_ascii_case(code))
    }

    /// Written from right to left.
    pub fn rtl(self) -> bool {
        matches!(self, Self::Ar | Self::Ur)
    }

    /// Which plural form fits `n`.
    fn plural(self, n: u64) -> usize {
        match self {
            // The noun does not change after a number.
            Self::Bn | Self::Id | Self::Tr | Self::Zh => 0,
            Self::En | Self::Es | Self::Ur => usize::from(n != 1),
            Self::Fr | Self::Hi | Self::Pt => usize::from(n > 1),
            Self::Ru => match (n % 10, n % 100) {
                (1, tens) if tens != 11 => 0,
                (2..=4, tens) if !(12..=14).contains(&tens) => 1,
                _ => 2,
            },
            Self::Ar => match (n, n % 100) {
                (0..=2, _) => n as usize,
                (_, 3..=10) => 3,
                (_, 11..) => 4,
                _ => 5,
            },
        }
    }
}

macro_rules! messages {
    ($($(#[$context:meta])* $name:ident,)*) => {
        /// Every text of the interface, with its place for translators.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Msg { $($(#[$context])* $name),* }

        impl Msg {
            #[cfg(test)]
            const ALL: &[Msg] = &[$(Msg::$name),*];
        }
    };
}

messages! {
    /// Panel heading.
    Title,
    /// Header button (short): starts private mode, which records nothing.
    PrivateOff,
    /// The same button while private mode is on: recording is paused.
    PrivateOn,
    /// The same button during a pause that ends by itself, at `{time}` or with the
    /// next copy.
    PausedUntil,
    PausedNext,
    /// Menu of that button: for how long to pause.
    PauseHeading,
    PauseOpen,
    Pause5,
    /// Do not record the next copy.
    PauseNext,
    /// Header button (short): opens a menu to clear the history.
    Clear,
    /// First row of that menu: close it, change nothing.
    Cancel,
    /// Second row: delete the whole history, keep favorites.
    ClearConfirm,
    /// Placeholder of the search field.
    Search,
    /// Tabs (short): the kinds of items in the history.
    TabTexts,
    TabImages,
    TabLinks,
    TabFiles,
    /// Tab, and heading of a settings section: where favorites are kept.
    TabFavorites,
    /// Header button (short): how long the history is kept. `0` is until the
    /// end of the login session.
    RetShort0,
    RetShort15,
    RetShort60,
    RetShort360,
    RetShort1440,
    /// The same choices, spelled out in a menu.
    RetLong0,
    RetLong15,
    RetLong60,
    RetLong360,
    RetLong1440,
    /// Kind of an item, singular, first word of its description.
    KindText,
    /// Source code.
    KindCode,
    KindColor,
    /// An email address.
    KindEmail,
    KindHtml,
    KindUrl,
    KindFile,
    KindFolder,
    KindVideo,
    KindAudio,
    KindImage,
    /// When an item was copied.
    AgeNow,
    AgeMin,
    AgeHour,
    /// Older items show a numeric date, in `strftime` notation.
    AgeDate,
    /// Size of an item.
    DetChars,
    DetLines,
    /// Number of copied files.
    DetItems,
    /// Footer (short), next to the Tab key: go to the next tab.
    HintSwitch,
    /// Footer (short), next to the keys Enter, Del and Esc. Also in menus and
    /// on buttons.
    Copy,
    Delete,
    Close,
    /// Footer (short), next to the Space key: look at the item.
    HintPreview,
    /// The same in the item menu.
    MenuPreview,
    /// Copy with bold, links and so on, not as plain text.
    MenuFormatted,
    /// Copy a link without the parameters that track visitors.
    MenuClean,
    /// Copy a text of several lines as one line.
    MenuOneLine,
    /// Copy JSON with line breaks and indentation.
    MenuJson,
    MenuBrowser,
    /// Name of the "…" button that opens the item menu.
    ItemMenu,
    /// Button in the search field.
    ClearSearch,
    /// Write a message to the copied address.
    MenuMail,
    /// Show the copied file in the file manager.
    MenuLocation,
    /// Copy the path of the copied file as text.
    MenuPath,
    MenuQr,
    /// Star an item; it is lost with the login session.
    StarSession,
    /// Star an item; it is saved.
    StarDisk,
    /// Settings, below "Favorites": keep them for this login session only.
    SessionOnly,
    /// Settings, below "Favorites": save them encrypted.
    LocalDisk,
    /// Settings: what happens to the clipboard when the source application closes.
    KeepHeading,
    KeepOn,
    KeepOff,
    MenuUnpin,
    /// Give a favorite a name.
    MenuTitle,
    /// Placeholder of the field for that name, and the button next to the Enter key.
    TitleHint,
    Save,
    /// Shown in place of the list.
    EmptyTab,
    EmptySearch,
    EmptyFavorites,
    EmptyPrivate,
    /// Notice: copied items are not being recorded at the moment.
    CaptureLost,
    /// Notice: a password manager asked not to record its last copy.
    SecretSkipped,
    /// Notices on the favorites tab. The keyring is the desktop's service for
    /// passwords and keys (GNOME Keyring, KWallet). Without it favorites are
    /// encrypted too, but with a key kept in a plain file: basic protection.
    KeyAbsent,
    KeyLocked,
    KeyHidden,
    KeyLost,
    /// Title of the preview page.
    Preview,
    QrCode,
    NoPreview,
    QrUnavailable,
    ActionFailed,
    /// Footer (short): the item was deleted. A button offers to undo that.
    Deleted,
    Undo,
    /// Footer (short): number of marked items, and the button to copy them as one.
    Marked,
    CopyTogether,
    /// Error: images were chosen to be copied together.
    ImagesApart,
    Settings,
    Language,
    /// Heading for the next three choices.
    Theme,
    /// Same as the system, for both the language and the theme.
    System,
    Dark,
    Light,
}

/// Message for `n`, in the right plural form.
pub fn trn(lang: Lang, msg: Msg, n: u64) -> String {
    let forms = tr(lang, msg);
    forms
        .split('|')
        .nth(lang.plural(n))
        .unwrap_or(forms)
        .replace("{n}", &n.to_string())
}

const ISOLATE: [char; 2] = ['\u{2068}', '\u{2069}'];

/// Keep sizes, paths and other foreign text in order within a sentence that
/// runs from right to left.
pub fn isolate(lang: Lang, text: String) -> String {
    if lang.rtl() {
        let [start, end] = ISOLATE;
        format!("{start}{text}{end}")
    } else {
        text
    }
}

/// Undo `isolate`, for searching.
pub fn without_isolates(text: String) -> String {
    if text.contains(ISOLATE) {
        text.replace(ISOLATE, "")
    } else {
        text
    }
}

/// `setting` is a language code or `system`; `names` are the locale names in
/// preference order (`glib::language_names()`). The first supported one
/// decides; anything else falls back to English.
pub fn detect<S: AsRef<str>>(setting: &str, names: &[S]) -> Lang {
    Lang::from_code(setting)
        .or_else(|| {
            names.iter().find_map(|name| {
                let code = name.as_ref().split(['_', '-', '.', '@']).next()?;
                Lang::from_code(code)
            })
        })
        .unwrap_or(Lang::En)
}

/// Retention choices in minutes with their short and long labels.
pub const RETENTION: [(u32, Msg, Msg); 5] = [
    (0, Msg::RetShort0, Msg::RetLong0),
    (15, Msg::RetShort15, Msg::RetLong15),
    (60, Msg::RetShort60, Msg::RetLong60),
    (360, Msg::RetShort360, Msg::RetLong360),
    (1440, Msg::RetShort1440, Msg::RetLong1440),
];

pub const TABS: [Msg; 5] = [
    Msg::TabTexts,
    Msg::TabImages,
    Msg::TabLinks,
    Msg::TabFiles,
    Msg::TabFavorites,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_language() {
        for (setting, names, expected) in [
            ("system", &["tr_TR.UTF-8", "tr"][..], Lang::Tr),
            ("system", &["TR-tr"], Lang::Tr),
            ("system", &["de_DE"], Lang::En),
            ("system", &["de_DE", "fr_CH", "en"], Lang::Fr),
            ("system", &["pt_PT.UTF-8"], Lang::Pt),
            ("system", &["zh_TW.UTF-8", "zh_TW", "zh", "C"], Lang::Zh),
            ("system", &["en_GB", "tr"], Lang::En),
            ("system", &["tro", "C"], Lang::En),
            ("en", &["tr"], Lang::En),
            ("ur", &["en_US"], Lang::Ur),
        ] {
            assert_eq!(detect(setting, names), expected, "{setting} {names:?}");
        }
    }

    #[test]
    fn counted_messages_have_every_plural_form() {
        let counted = [
            Msg::AgeMin,
            Msg::AgeHour,
            Msg::DetChars,
            Msg::DetLines,
            Msg::DetItems,
            Msg::Marked,
        ];
        for &lang in Lang::ALL {
            let last = (0..200).map(|n| lang.plural(n)).max().unwrap();
            for &msg in Msg::ALL {
                let text = tr(lang, msg);
                let place = format!("{lang:?} {msg:?}");
                assert!(!text.trim().is_empty() && text.trim() == text, "{place}");
                let forms: Vec<_> = text.split('|').collect();
                if counted.contains(&msg) {
                    assert!([1, last + 1].contains(&forms.len()), "{place}");
                    // Only forms for a single number may leave it out.
                    assert!(forms.last().unwrap().contains("{n}"), "{place}");
                } else {
                    assert_eq!(forms.len(), 1, "{place}");
                    let text = if msg == Msg::PausedUntil {
                        assert!(text.contains("{time}"), "{place}");
                        &text.replace("{time}", "")
                    } else {
                        text
                    };
                    assert!(!text.contains(['{', '}']), "{place}");
                }
            }
        }
    }

    #[test]
    fn plural_forms_follow_the_number() {
        for (lang, expected) in [
            (Lang::En, "0 lines, 1 line, 2 lines, 21 lines"),
            (Lang::Tr, "0 satır, 1 satır, 2 satır, 21 satır"),
            (Lang::Fr, "0 ligne, 1 ligne, 2 lignes, 21 lignes"),
            (Lang::Ru, "0 строк, 1 строка, 2 строки, 21 строка"),
        ] {
            let lines = [0, 1, 2, 21].map(|n| trn(lang, Msg::DetLines, n));
            assert_eq!(lines.join(", "), expected);
        }
        let ru = |n| Lang::Ru.plural(n);
        assert_eq!([5, 11, 12, 14, 22, 111, 122].map(ru), [2, 2, 2, 2, 1, 2, 1]);
        let ar = |n| Lang::Ar.plural(n);
        assert_eq!(
            [0, 1, 2, 3, 10, 11, 99, 100, 102, 103, 111].map(ar),
            [0, 1, 2, 3, 3, 4, 4, 5, 5, 3, 4]
        );
    }

    #[test]
    fn only_right_to_left_text_is_isolated() {
        let size = || "64×48".to_owned();
        assert_eq!(isolate(Lang::En, size()), "64×48");
        let isolated = isolate(Lang::Ar, size());
        assert_eq!(isolated, "\u{2068}64×48\u{2069}");
        assert_eq!(without_isolates(isolated), "64×48");
    }
}
