//! TinyASR language packs and shared assets, pinned to one Hugging Face revision.

/// Pinned revision of `TelegramMessenger/TinyASR`, so sizes below never drift.
pub const BASE_URL: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models/";

/// A gzip-compressed file installed (decompressed) as `file_name`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub file_name: &'static str,
    pub gz_size: u64,
}

/// Download URL of the gzip-compressed form of an installed file.
pub fn asset_url(file_name: &str) -> String {
    format!("{}{}.gz", BASE_URL, file_name)
}

/// Voice activity model every pack needs.
pub const VAD: Asset = Asset { file_name: "silero_vad.onnx", gz_size: 1_936_861 };
/// Spoken-language identifier, used to pick a language in multi-language packs.
pub const LID: Asset = Asset { file_name: "tinylid.bin", gz_size: 3_877_996 };
pub const SHARED_ASSETS: [Asset; 2] = [VAD, LID];

/// A recognizer pack. `name` is its file stem; `languages` are the selectable codes it
/// serves, which may differ from the name (`uz` also has English; `no` is also `nb`/`nn`).
#[derive(Debug, Clone, Copy)]
pub struct Pack {
    pub name: &'static str,
    pub gz_size: u64,
    pub popular: bool,
    pub languages: &'static [&'static str],
}

impl Pack {
    pub fn file_name(&self) -> String {
        format!("{}.tzf", self.name)
    }
}

const fn pack(name: &'static str, gz_size: u64, popular: bool, languages: &'static [&'static str]) -> Pack {
    Pack { name, gz_size, popular, languages }
}

/// Popular packs first; the first is the default (`config::DEFAULT_TINYASR_PACK`).
pub const PACKS: &[Pack] = &[
    pack("en-es-it-pt", 32_201_841, true, &["en", "es", "it", "pt"]),
    pack("en-ru-uk", 33_400_935, true, &["en", "ru", "uk"]),
    pack("fr-de", 32_274_593, true, &["fr", "de"]),
    pack("hi-mr-ur", 31_845_582, true, &["hi", "mr", "ur"]),
    pack("ta-te-kn-ml", 38_749_394, true, &["ta", "te", "kn", "ml"]),
    pack("zh", 37_248_428, true, &["zh"]),
    pack("ja", 38_764_152, true, &["ja"]),
    pack("ko", 37_771_646, true, &["ko"]),
    pack("pl-cs-sk", 31_813_763, true, &["pl", "cs", "sk"]),
    pack("nl-sv-no-da-is-af", 38_278_216, true, &["nl", "sv", "no", "nb", "nn", "da", "is", "af"]),
    pack("tr-az", 31_313_496, true, &["tr", "az"]),
    pack("id-ms", 31_307_736, true, &["id", "ms"]),
    pack("ar", 31_288_180, true, &["ar"]),
    pack("vi", 36_794_068, true, &["vi"]),
    pack("am", 36_730_123, false, &["am"]),
    pack("be", 36_771_925, false, &["be"]),
    pack("bg-sr-hr-bs-sl-mk", 36_792_910, false, &["bg", "sr", "hr", "bs", "sl", "mk"]),
    pack("bn", 35_834_382, false, &["bn"]),
    pack("el", 35_845_004, false, &["el"]),
    pack("en-fa", 30_111_631, false, &["en", "fa"]),
    pack("en-km", 30_127_841, false, &["en", "km"]),
    pack("fa", 35_815_690, false, &["fa"]),
    pack("gu-bn-pa-si-or-as", 38_290_793, false, &["gu", "bn", "pa", "si", "or", "as"]),
    pack("he", 37_799_563, false, &["he"]),
    pack("hu-fi-et", 37_774_766, false, &["hu", "fi", "et"]),
    pack("ka-hy", 36_813_389, false, &["ka", "hy"]),
    pack("kk-ky", 37_766_858, false, &["kk", "ky"]),
    pack("ku", 36_787_158, false, &["ku"]),
    pack("lt-lv", 36_807_639, false, &["lt", "lv"]),
    pack("mn", 36_715_471, false, &["mn"]),
    pack("my", 35_838_550, false, &["my"]),
    pack("ro-sq", 36_809_390, false, &["ro", "sq"]),
    pack("tg", 36_742_394, false, &["tg"]),
    pack("th-lo", 36_804_870, false, &["th", "lo"]),
    pack("tk", 36_778_359, false, &["tk"]),
    pack("tt-ba", 37_754_681, false, &["tt", "ba"]),
    pack("uz", 34_192_838, false, &["en", "uz"]),
    pack("yue", 39_728_127, false, &["yue"]),
];

/// Only catalogued names resolve, so a pack name can never become a path.
pub fn find_pack(name: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| p.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn catalog_is_complete_ordered_and_unique() {
        assert_eq!(PACKS.len(), 38);
        assert_eq!(PACKS.iter().filter(|p| p.popular).count(), 14);
        // Popular packs come first
        let first_other = PACKS.iter().position(|p| !p.popular).unwrap();
        assert!(PACKS[first_other..].iter().all(|p| !p.popular));
        assert_eq!(PACKS[0].name, crate::config::DEFAULT_TINYASR_PACK);

        let names: HashSet<_> = PACKS.iter().map(|p| p.name).collect();
        assert_eq!(names.len(), PACKS.len());
        for p in PACKS {
            assert!(p.gz_size > 25_000_000 && p.gz_size < 45_000_000, "{}", p.name);
            assert!(p.name.chars().all(|c| c.is_ascii_lowercase() || c == '-'), "{}", p.name);
            assert!(p.languages.iter().all(|l| (2..=3).contains(&l.len())), "{}", p.name);
            // Languages follow the name except where the real pack headers differ
            if !["uz", "nl-sv-no-da-is-af"].contains(&p.name) {
                assert_eq!(p.languages, p.name.split('-').collect::<Vec<_>>(), "{}", p.name);
            }
        }
        assert_eq!(find_pack("uz").unwrap().languages, ["en", "uz"]);
        assert_eq!(find_pack("nl-sv-no-da-is-af").unwrap().languages, ["nl", "sv", "no", "nb", "nn", "da", "is", "af"]);
    }

    #[test]
    fn urls_and_lookup() {
        assert_eq!(
            asset_url(VAD.file_name),
            "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models/silero_vad.onnx.gz"
        );
        assert!(asset_url(LID.file_name).ends_with("/models/tinylid.bin.gz"));
        let p = find_pack("en-ru-uk").unwrap();
        assert_eq!(p.languages, ["en", "ru", "uk"]);
        assert_eq!(p.file_name(), "en-ru-uk.tzf");
        for bad in ["", "../en-ru-uk", "en-ru-uk.tzf", "EN-RU-UK", "tinylid"] {
            assert!(find_pack(bad).is_none(), "{bad}");
        }
    }
}
