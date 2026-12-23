//! Names in old ZIP archives. Without the UTF-8 mark, a name is a row of bytes in whatever code
//! page the computer that made the archive used, and the archive does not say which one that was.

use serde::{Deserialize, Serialize};

use encoding_rs::Encoding;

/// The character set of names that are not marked as UTF-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameEncoding {
    /// Guess it from all the names of the archive.
    #[default]
    Auto,
    Utf8,
    Cp437,
    Cp850,
    Cp852,
    Cp866,
    Windows1250,
    Windows1251,
    Windows1252,
    ShiftJis,
    Gbk,
    Big5,
    EucKr,
}

impl NameEncoding {
    pub const ALL: [Self; 13] = [
        Self::Auto,
        Self::Utf8,
        Self::Cp437,
        Self::Cp850,
        Self::Cp852,
        Self::Cp866,
        Self::Windows1250,
        Self::Windows1251,
        Self::Windows1252,
        Self::ShiftJis,
        Self::Gbk,
        Self::Big5,
        Self::EucKr,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Detect automatically",
            Self::Utf8 => "Unicode (UTF-8)",
            Self::Cp437 => "DOS US (437)",
            Self::Cp850 => "DOS Western Europe (850)",
            Self::Cp852 => "DOS Central Europe (852)",
            Self::Cp866 => "DOS Cyrillic (866)",
            Self::Windows1250 => "Windows Central Europe (1250)",
            Self::Windows1251 => "Windows Cyrillic (1251)",
            Self::Windows1252 => "Windows Western Europe (1252)",
            Self::ShiftJis => "Japanese (Shift JIS)",
            Self::Gbk => "Chinese simplified (GBK)",
            Self::Big5 => "Chinese traditional (Big5)",
            Self::EucKr => "Korean (EUC-KR)",
        }
    }

    fn decode(self, bytes: &[u8]) -> String {
        let dos = |table: &str| {
            let high: Vec<char> = table.chars().collect();
            let char = |&b: &u8| if b < 128 { b as char } else { high[usize::from(b) - 128] };
            bytes.iter().map(char).collect()
        };
        let known = |encoding: &'static Encoding| {
            encoding.decode_without_bom_handling(bytes).0.into_owned()
        };
        match self {
            Self::Auto | Self::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Self::Cp437 => dos(CP437),
            Self::Cp850 => dos(CP850),
            Self::Cp852 => dos(CP852),
            Self::Cp866 => known(encoding_rs::IBM866),
            Self::Windows1250 => known(encoding_rs::WINDOWS_1250),
            Self::Windows1251 => known(encoding_rs::WINDOWS_1251),
            Self::Windows1252 => known(encoding_rs::WINDOWS_1252),
            Self::ShiftJis => known(encoding_rs::SHIFT_JIS),
            Self::Gbk => known(encoding_rs::GB18030),
            Self::Big5 => known(encoding_rs::BIG5),
            Self::EucKr => known(encoding_rs::EUC_KR),
        }
    }
}

/// Read the names of an archive; `true` marks one that says it is UTF-8.
pub(crate) fn decode_names(names: &[(&[u8], bool)], encoding: NameEncoding) -> Vec<String> {
    let encoding = match encoding {
        NameEncoding::Auto => {
            let unmarked = names.iter().filter(|(name, utf8)| !utf8 && !name.is_ascii());
            guess(&unmarked.map(|n| n.0).collect::<Vec<_>>(), central_europe())
        }
        chosen => chosen,
    };
    names
        .iter()
        .map(|&(name, utf8)| match std::str::from_utf8(name) {
            Ok(text) if utf8 || name.is_ascii() => text.to_owned(),
            _ => encoding.decode(name),
        })
        .collect()
}

/// The code page in which the names look most like words.
fn guess(names: &[&[u8]], central_europe: bool) -> NameEncoding {
    if names.iter().all(|n| std::str::from_utf8(n).is_ok_and(|text| !is_chance_utf8(text))) {
        return NameEncoding::Utf8;
    }
    // The first of equally good ones wins; ZIP was made with 437 in mind.
    let mut candidates = [
        NameEncoding::Cp437,
        NameEncoding::Cp852,
        NameEncoding::Cp850,
        NameEncoding::Windows1250,
        NameEncoding::Windows1252,
        NameEncoding::Cp866,
    ];
    if central_europe {
        candidates.swap(0, 1);
    }
    let score = |encoding: NameEncoding| -> i64 {
        let points = |name: &&[u8]| score(&encoding.decode(name), central_europe);
        names.iter().map(points).sum()
    };
    let mut best = (candidates[0], score(candidates[0]));
    for &candidate in &candidates[1..] {
        let points = score(candidate);
        if points > best.1 {
            best = (candidate, points);
        }
    }
    best.0
}

/// Two accented letters of a DOS code page can form one valid UTF-8 letter of a far-away script
/// ("sout\u{11b}\u{17e}"). Real words of such scripts have more than one letter in a row.
fn is_chance_utf8(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut found = false;
    for (i, c) in chars.iter().enumerate() {
        if c.is_ascii() {
            continue;
        }
        let latin = |at: Option<usize>| {
            at.and_then(|at| chars.get(at)).is_some_and(char::is_ascii_alphabetic)
        };
        let alone = !latin(i.checked_sub(1)) && !latin(Some(i + 1));
        if !('\u{590}'..'\u{800}').contains(c) || alone {
            return false;
        }
        found = true;
    }
    found
}

fn score(text: &str, central_europe: bool) -> i64 {
    const CENTRAL: &str = "čďěňřšťůžľĺŕąćęłńśźż";
    // Letters of one language only, which other bytes often turn into.
    const RARE: &str = "őűđățșţşß";
    const WESTERN: &str = "àèêìïòùûñåæøãõ";
    const COMMON: &str = "áéíóúýäöüôâîëç";
    let (central, western) = if central_europe { (4, 2) } else { (3, 3) };
    let cyrillic = |c: char| ('\u{400}'..'\u{460}').contains(&c);
    let mut points = 0;
    let mut before = ' ';
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii() {
            let lower = c.to_lowercase().next().unwrap_or(c);
            let after = chars.peek().copied().unwrap_or(' ');
            points += if c.is_uppercase() && before.is_lowercase() {
                -3
            } else if cyrillic(c) {
                // Only whole words count: a lone one is an accented letter of another alphabet.
                if cyrillic(before) || cyrillic(after) { 2 } else { -3 }
            } else if CENTRAL.contains(lower) {
                central
            } else if COMMON.contains(lower) {
                4
            } else if RARE.contains(lower) {
                2
            } else if WESTERN.contains(lower) {
                western
            } else if c.is_alphabetic() {
                -1
            } else {
                -4
            };
        }
        before = c;
    }
    points
}

/// Where a tie between Central and Western Europe should go.
#[cfg(windows)]
fn central_europe() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        safe fn GetOEMCP() -> u32;
        safe fn GetUserDefaultLangID() -> u16;
    }
    // Hungarian, Czech, Polish, Romanian, Croatian and Serbian, Slovak, Slovenian
    let language = GetUserDefaultLangID() & 0x3FF;
    GetOEMCP() == 852 || [0x0e, 0x05, 0x15, 0x18, 0x1a, 0x1b, 0x24].contains(&language)
}

#[cfg(not(windows))]
fn central_europe() -> bool {
    let set = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    let language = set("LC_ALL").or_else(|| set("LC_CTYPE")).or_else(|| set("LANG"));
    language.is_some_and(|l| {
        ["cs", "sk", "pl", "hu", "ro", "hr", "sl"].iter().any(|code| l.starts_with(code))
    })
}

const CP437: &str = "\
    ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒ\
    áíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
    └┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
    αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const CP850: &str = "\
    ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒ\
    áíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐\
    └┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀\
    ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";
const CP852: &str = "\
    ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×č\
    áíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐\
    └┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀\
    ÓßÔŃńňŠšŔÚŕŰýÝţ´\u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}";

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(text: &str, encoding: NameEncoding) -> Vec<u8> {
        let byte = |c: char| (0..=255u8).find(|&b| encoding.decode(&[b]) == c.to_string());
        text.chars().map(|c| byte(c).unwrap_or_else(|| panic!("no {c} in {encoding:?}"))).collect()
    }

    #[test]
    fn tables_are_complete() {
        for table in [CP437, CP850, CP852] {
            assert_eq!(table.chars().count(), 128);
        }
        assert_eq!(NameEncoding::Cp852.decode(&[0x50, 0xFD, 0xA1]), "Pří");
        assert_eq!(NameEncoding::Cp437.decode(&[0x81, 0xE1, 0xFF]), "üß\u{a0}");
    }

    #[test]
    fn code_pages_are_recognized() {
        use NameEncoding::*;
        for central in [true, false] {
            for (text, encodings) in [
                ("Příliš žluťoučký kůň.txt", &[Cp852, Windows1250][..]),
                ("fotky/Dovolená Šumava/Děti.jpg", &[Cp852, Windows1250]),
                ("SMLOUVA Č. 12 – PŘÍLOHA.pdf", &[Windows1250]),
                ("Závěrečná práce.docx", &[Cp852, Windows1250]),
                ("soutěž.doc", &[Cp852]),
                ("Zażółć gęślą jaźń.txt", &[Cp852, Windows1250]),
                ("Größe und Müller.txt", &[Cp437, Cp850, Cp852, Windows1250, Windows1252]),
                ("Договор об аренде.doc", &[Cp866]),
            ] {
                for &encoding in encodings {
                    let bytes = encode(text, encoding);
                    let found = guess(&[&bytes], central);
                    assert_eq!(found.decode(&bytes), text, "{encoding:?} taken for {found:?}");
                }
            }
        }
        let bytes = encode("été à la plage mañana.txt", Cp437);
        assert_eq!(guess(&[&bytes], false), Cp437);
    }

    #[test]
    fn utf8_and_marks_are_respected() {
        let utf8 = "žluťoučký".as_bytes();
        assert_eq!(guess(&[utf8, "ملف.txt".as_bytes()], true), NameEncoding::Utf8);
        let legacy = encode("kůň", NameEncoding::Cp852);
        let names = [(utf8, true), (&legacy[..], false), (&b"plain"[..], false)];
        assert_eq!(
            decode_names(&names, NameEncoding::Auto),
            ["žluťoučký", "kůň", "plain"]
        );
        // A choice does not change names that are known to be right.
        assert_eq!(decode_names(&names, NameEncoding::Windows1252)[0], "žluťoučký");
    }
}
