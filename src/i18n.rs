//! Built-in English and Turkish strings.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Tr,
}

macro_rules! messages {
    ($($name:ident => $en:literal, $tr:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Msg { $($name),* }

        impl Msg {
            #[cfg(test)]
            pub const ALL: &[Msg] = &[$(Msg::$name),*];
        }

        pub fn tr(lang: Lang, msg: Msg) -> &'static str {
            match (lang, msg) {
                $((Lang::En, Msg::$name) => $en, (Lang::Tr, Msg::$name) => $tr,)*
            }
        }
    };
}

messages! {
    Title => "Clipboard", "Pano";
    PrivateOff => "Private mode", "Gizli mod";
    PrivateOn => "Recording paused", "Kayıt durdu";
    Clear => "Clear", "Temizle";
    Cancel => "Cancel", "Vazgeç";
    ClearConfirm => "Clear all except favorites", "Favoriler hariç temizle";
    Search => "Search clipboard…", "Panoda ara…";
    TabTexts => "Texts", "Metinler";
    TabImages => "Images", "Resimler";
    TabLinks => "Links", "Bağlantılar";
    TabFiles => "Files", "Dosyalar";
    TabFavorites => "Favorites", "Favoriler";
    RetShort0 => "Session", "Oturum";
    RetShort15 => "15 min", "15 dk";
    RetShort60 => "1 h", "1 sa";
    RetShort360 => "6 h", "6 sa";
    RetShort1440 => "24 h", "24 sa";
    RetLong0 => "End of session", "Oturum sonu";
    RetLong15 => "15 minutes", "15 dakika";
    RetLong60 => "1 hour", "1 saat";
    RetLong360 => "6 hours", "6 saat";
    RetLong1440 => "24 hours", "24 saat";
    KindText => "Text", "Metin";
    KindCode => "Code", "Kod";
    KindColor => "Color", "Renk";
    KindEmail => "Email", "E-posta";
    KindHtml => "HTML", "HTML";
    KindUrl => "Link", "Bağlantı";
    KindFile => "File", "Dosya";
    KindFolder => "Folder", "Klasör";
    KindVideo => "Video", "Video";
    KindAudio => "Audio", "Ses";
    KindImage => "Image", "Resim";
    AgeNow => "Now", "Şimdi";
    AgeMin => "{n} min ago", "{n} dk önce";
    AgeHour => "{n} h ago", "{n} sa önce";
    DetChars => "{n} chars", "{n} karakter";
    DetLines => "{n} lines", "{n} satır";
    DetItems => "{n} items", "{n} öğe";
    HintSwitch => "Switch", "Sekme";
    HintCopy => "Copy", "Kopyala";
    HintPreview => "Preview", "Önizle";
    HintDelete => "Delete", "Sil";
    HintClose => "Close", "Kapat";
    MenuCopy => "Copy", "Kopyala";
    MenuPreview => "Preview", "Önizle";
    MenuFormatted => "Copy formatted", "Biçimli kopyala";
    MenuBrowser => "Open in browser", "Tarayıcıda aç";
    ItemMenu => "Item menu", "Öğe menüsü";
    ClearSearch => "Clear search", "Aramayı temizle";
    MenuMail => "Compose email", "E-posta yaz";
    MenuLocation => "Open location", "Konumu aç";
    MenuPath => "Copy path", "Yolu kopyala";
    MenuQr => "Show QR code", "QR kod göster";
    StarSession => "Star for this session", "Bu oturumda favoriye ekle";
    StarDisk => "Save locally (unencrypted)", "Diske kaydet (şifresiz)";
    SessionOnly => "This session only", "Yalnızca bu oturum";
    LocalDisk => "On disk (unencrypted)", "Diskte (şifresiz)";
    MenuUnpin => "Remove from favorites", "Favorilerden çıkar";
    MenuDelete => "Delete", "Sil";
    EmptyTab => "This tab is empty", "Bu sekme henüz boş";
    EmptySearch => "No results in this tab", "Bu sekmede sonuç yok";
    EmptyFavorites => "Starred items stay here", "Yıldızladığın kayıtlar burada kalır";
    EmptyPrivate => "Private mode is on; nothing is recorded", "Gizli mod açık, geçmiş kaydedilmiyor";
    CaptureLost => "New copies aren’t being saved. Reconnecting…", "Yeni kopyaladıkların kaydedilmiyor. Yeniden bağlanılıyor…";
    KeyAbsent => "Basic protection: no keyring found", "Temel koruma: anahtarlık bulunamadı";
    KeyLocked => "Basic protection: the keyring is locked or unavailable", "Temel koruma: anahtarlık kilitli veya kullanılamıyor";
    KeyHidden => "Some favorites stay hidden until the keyring is available", "Anahtarlık açılana kadar bazı favoriler gizli kalır";
    KeyLost => "Saved favorites can’t be opened. Their key or files are missing or damaged", "Kayıtlı favoriler açılamıyor. Anahtar veya dosyalar eksik ya da bozuk";
    Preview => "Preview", "Önizleme";
    QrCode => "QR code", "QR kod";
    NoPreview => "No preview", "Önizleme yok";
    QrUnavailable => "QR code unavailable", "QR oluşturulamadı";
    ActionFailed => "Action failed", "İşlem tamamlanamadı";
    Settings => "Settings", "Ayarlar";
    Language => "Language", "Dil";
    Theme => "Theme", "Tema";
    System => "System", "Sistem";
    Dark => "Dark", "Koyu";
    Light => "Light", "Açık";
}

/// Message with its `{n}` placeholder filled in.
pub fn trn(lang: Lang, msg: Msg, n: impl std::fmt::Display) -> String {
    let n = n.to_string();
    if lang == Lang::En && n == "1" {
        match msg {
            Msg::DetChars => return "1 char".into(),
            Msg::DetLines => return "1 line".into(),
            Msg::DetItems => return "1 item".into(),
            _ => {}
        }
    }
    tr(lang, msg).replace("{n}", &n)
}

/// `setting` is `en`, `tr` or `system`; `names` are the locale names in
/// preference order (`glib::language_names()`). The first English or Turkish
/// name decides; anything else falls back to English.
pub fn detect<S: AsRef<str>>(setting: &str, names: &[S]) -> Lang {
    match setting {
        "en" => return Lang::En,
        "tr" => return Lang::Tr,
        _ => {}
    }
    for name in names {
        let code = name
            .as_ref()
            .split(['_', '-', '.', '@'])
            .next()
            .unwrap_or("");
        if code.eq_ignore_ascii_case("tr") {
            return Lang::Tr;
        }
        if code.eq_ignore_ascii_case("en") {
            return Lang::En;
        }
    }
    Lang::En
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
        assert_eq!(detect("system", &["tr_TR.UTF-8", "tr"]), Lang::Tr);
        assert_eq!(detect("system", &["TR-tr"]), Lang::Tr);
        assert_eq!(detect("system", &["de_DE"]), Lang::En);
        assert_eq!(detect("en", &["tr"]), Lang::En);
        assert_eq!(detect("tr", &["en_US"]), Lang::Tr);
        assert_eq!(detect("system", &["en_GB", "tr"]), Lang::En);
        assert_eq!(detect("system", &["tro", "C"]), Lang::En);
    }

    #[test]
    fn every_message_is_translated() {
        for &msg in Msg::ALL {
            assert!(!tr(Lang::En, msg).is_empty(), "{msg:?}");
            assert!(!tr(Lang::Tr, msg).is_empty(), "{msg:?}");
            assert_eq!(
                tr(Lang::En, msg).contains("{n}"),
                tr(Lang::Tr, msg).contains("{n}")
            );
        }
        assert_eq!(trn(Lang::Tr, Msg::AgeMin, 5), "5 dk önce");
        assert_eq!(trn(Lang::En, Msg::DetChars, 1), "1 char");
    }
}
