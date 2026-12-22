//! Local text classification. Expose only BCP 47 tags to extensions.
use serde_json::{json, Value};

fn tag(lang: whatlang::Lang) -> &'static str {
    match lang.code() {
        "epo" => "eo",
        "eng" => "en",
        "rus" => "ru",
        "cmn" => "zh",
        "spa" => "es",
        "por" => "pt",
        "ita" => "it",
        "ben" => "bn",
        "fra" => "fr",
        "deu" => "de",
        "ukr" => "uk",
        "kat" => "ka",
        "ara" => "ar",
        "hin" => "hi",
        "jpn" => "ja",
        "heb" => "he",
        "yid" => "yi",
        "pol" => "pl",
        "amh" => "am",
        "jav" => "jv",
        "kor" => "ko",
        "nob" => "nb",
        "dan" => "da",
        "swe" => "sv",
        "fin" => "fi",
        "tur" => "tr",
        "nld" => "nl",
        "hun" => "hu",
        "ces" => "cs",
        "ell" => "el",
        "bul" => "bg",
        "bel" => "be",
        "mar" => "mr",
        "kan" => "kn",
        "ron" => "ro",
        "slv" => "sl",
        "hrv" => "hr",
        "srp" => "sr",
        "mkd" => "mk",
        "lit" => "lt",
        "lav" => "lv",
        "est" => "et",
        "tam" => "ta",
        "vie" => "vi",
        "urd" => "ur",
        "tha" => "th",
        "guj" => "gu",
        "uzb" => "uz",
        "pan" => "pa",
        "aze" => "az",
        "ind" => "id",
        "tel" => "te",
        "pes" => "fa",
        "mal" => "ml",
        "ori" => "or",
        "mya" => "my",
        "nep" => "ne",
        "sin" => "si",
        "khm" => "km",
        "tuk" => "tk",
        "aka" => "ak",
        "zul" => "zu",
        "sna" => "sn",
        "afr" => "af",
        "lat" => "la",
        "slk" => "sk",
        "cat" => "ca",
        "tgl" => "tl",
        "hye" => "hy",
        "cym" => "cy",
        _ => "und",
    }
}

fn sample(text: &str) -> &str {
    &text[..text.floor_char_boundary(text.len().min(65536))]
}

pub(super) fn page(doc: &dom::Document) -> &'static str {
    whatlang::detect(sample(&crate::extract_visible_text(doc)))
        .filter(|info| info.is_reliable())
        .map_or("und", |info| tag(info.lang()))
}

pub(super) fn detect(input: &str) -> Value {
    let text = sample(input);
    let Some(info) = whatlang::detect(text) else {
        return json!({"isReliable":false,"languages":[]});
    };
    let mut weights = std::collections::BTreeMap::new();
    let mut total = 0;
    for line in text.lines() {
        let n = line.chars().filter(|c| c.is_alphabetic()).count();
        if n == 0 {
            continue;
        }
        let lang = if n >= 32 && line.len() < text.len() {
            whatlang::detect(line)
                .filter(|v| v.is_reliable())
                .map_or(info.lang(), |v| v.lang())
        } else {
            info.lang()
        };
        *weights.entry(tag(lang)).or_insert(0usize) += n;
        total += n;
    }
    let mut languages = weights.into_iter().collect::<Vec<_>>();
    languages.sort_by_key(|(_, weight)| std::cmp::Reverse(*weight));
    let languages=languages.into_iter().take(3).map(|(language,weight)|json!({"language":language,"percentage":(weight*100+total/2)/total})).collect::<Vec<_>>();
    json!({"isReliable":info.is_reliable(),"languages":languages})
}
