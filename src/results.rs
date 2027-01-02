//! Checks the files that a script made, before anybody gets them. Nothing here trusts who
//! made them.

use crate::files::{self, Entry};

const TYPES: [&str; 9] = [
    "xlsx", "csv", "docx", "pdf", "png", "txt", "md", "py", "zip",
];
const MAX_NAME: usize = 80;
const MAX_INSIDE: usize = 50;
const MAX_UNPACKED: u64 = 60 * 1024 * 1024;

/// Parts of an Office file that run something or bring something from elsewhere.
const FORBIDDEN: [&str; 4] = ["vbaproject", "externallinks/", "embeddings/", "activex"];
/// Fields of Word that open something from elsewhere.
const FETCHES: [&str; 3] = ["INCLUDEPICTURE", "INCLUDETEXT", "DDEAUTO"];
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Returns whether it has a program inside, or what is wrong, for the maker to fix.
pub fn check(name: &str, bytes: &[u8]) -> Result<bool, String> {
    let simple = |c: char| c.is_alphanumeric() || " -_.()".contains(c);
    if name.starts_with(['.', ' ', '-']) || !name.chars().all(simple) {
        return Err(format!(
            "{name}: use only letters, digits, - and _ in the name"
        ));
    }
    if name.chars().count() > MAX_NAME {
        return Err("the name is too long".into());
    }
    if bytes.is_empty() {
        return Err(format!("{name} is empty"));
    }
    match ending(name)? {
        "zip" => check_zip(name, bytes),
        ending => check_content(name, ending, bytes),
    }
}

fn ending(name: &str) -> Result<&'static str, String> {
    let found = name.rsplit_once('.').map(|(_, ending)| ending);
    let known = TYPES.into_iter().find(|known| Some(*known) == found);
    known.ok_or_else(|| format!("{name}: only these types: {}", TYPES.join(", ")))
}

fn check_content(name: &str, ending: &str, bytes: &[u8]) -> Result<bool, String> {
    let good = match ending {
        "xlsx" => return check_office(name, "xl/workbook.xml", bytes),
        "docx" => return check_office(name, "word/document.xml", bytes),
        "csv" if has_formula(bytes) => {
            return Err(format!(
                "{name}: a csv keeps no formulas. Put the results, or make an xlsx"
            ));
        }
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "pdf" => bytes.starts_with(b"%PDF-") && !pdf_acts(bytes),
        _ => std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0),
    };
    match good {
        true => Ok(ending == "py"),
        false => Err(format!("{name} is not a good {ending} file")),
    }
}

fn has_formula(csv: &[u8]) -> bool {
    let csv = csv.strip_prefix("\u{feff}".as_bytes()).unwrap_or(csv);
    let mut cells = csv.split(|byte| b",;\t\r\n".contains(byte));
    cells.any(|cell| {
        let cell = cell.trim_ascii_start();
        let cell = cell.strip_prefix(b"\"").unwrap_or(cell).trim_ascii_start();
        // A number, a phone and @someone are fine.
        let calls = cell.contains(&b'(') || cell.contains(&b'|');
        cell.starts_with(b"=") || calls && cell.first().is_some_and(|first| b"+-@".contains(first))
    })
}

fn check_office(name: &str, main: &str, bytes: &[u8]) -> Result<bool, String> {
    let broken = || format!("{name} does not open");
    let entries = files::zip_entries(bytes).ok_or_else(broken)?;
    if !entries.iter().any(|entry| entry.name == main) {
        return Err(broken());
    }
    let forbidden = |entry: &Entry| {
        let name = entry.name.to_lowercase();
        FORBIDDEN.iter().any(|part| name.contains(part))
    };
    if entries.iter().any(forbidden) {
        return Err(format!(
            "{name} has macros, links to other files or things inside it"
        ));
    }
    let (mut left, mut wrong) = (MAX_UNPACKED, Vec::new());
    for entry in &entries {
        let content = entry.unpack(bytes, left).ok_or_else(broken)?;
        left -= content.len() as u64;
        if left == 0 {
            return Err(format!("{name} is too big inside"));
        }
        let is_links = entry.name.to_lowercase().ends_with(".rels");
        if is_links && !links_stay_inside(&content) {
            return Err(format!("{name} brings something from elsewhere"));
        }
        let content = String::from_utf8_lossy(&content);
        if FETCHES.iter().any(|field| content.contains(field)) {
            return Err(format!("{name} brings something from elsewhere"));
        }
        let is_types = entry.name.eq_ignore_ascii_case("[Content_Types].xml");
        if is_types && content.to_lowercase().contains("macroenabled") {
            return Err(format!("{name} has macros"));
        }
        if let Some(sheet) = entry.name.strip_prefix("xl/worksheets/") {
            let sheet = sheet.trim_end_matches(".xml");
            wrong.extend(failed_cells(&content).map(|cell| format!("{sheet} {cell}")));
        }
    }
    if !wrong.is_empty() {
        wrong.truncate(10);
        let cells = wrong.join(", ");
        return Err(format!(
            "{name}: the formulas in these cells give an error: {cells}"
        ));
    }
    Ok(false)
}

/// Whether all that an Office file points to is in it. Links that someone has to click are fine.
fn links_stay_inside(rels: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(rels) else {
        return false;
    };
    // Other ways of writing the same, that Office understands and we do not.
    if text.contains(['\0']) || text.contains("<!") || text.contains("&#") {
        return false;
    }
    let click = format!(" Type=\"{OFFICE}/hyperlink\"");
    let mut outside = text
        .split('<')
        .filter(|tag| tag.to_lowercase().contains("external"));
    outside.all(|tag| tag.contains(&click) && !tag.contains('\''))
}

/// Whether a PDF runs or brings along something, also in its compressed parts.
fn pdf_acts(bytes: &[u8]) -> bool {
    const ACTS: [&[u8]; 4] = [b"/JavaScript", b"/Launch", b"/EmbeddedFile", b"/Encrypt"];
    let has = |text: &[u8], part: &[u8]| files::position(text, part).is_some();
    let acts = |text: &[u8]| {
        let text = without_codes(text);
        ACTS.iter().any(|act| has(&text, act))
    };
    let groups = |text: &[u8]| text.windows(7).filter(|part| part == b"/ObjStm").count();
    let hides_groups = groups(&without_codes(bytes)) != groups(bytes);
    let mut inside = false;
    let opened = files::pdf_groups(bytes, |group| inside |= acts(group));
    opened != Some(true) || inside || hides_groups || acts(bytes)
}

/// In a PDF, /J#61va is the same as /Java.
fn without_codes(text: &[u8]) -> Vec<u8> {
    let (mut plain, mut at) = (Vec::with_capacity(text.len()), 0);
    while let Some(byte) = text.get(at) {
        let code = text.get(at + 1..at + 3).filter(|_| *byte == b'#');
        let code = code.and_then(|code| std::str::from_utf8(code).ok());
        let code = code.and_then(|code| u8::from_str_radix(code, 16).ok());
        plain.push(code.unwrap_or(*byte));
        at += if code.is_some() { 3 } else { 1 };
    }
    plain
}

/// Cells whose result is an error, such as #NAME?.
fn failed_cells(sheet: &str) -> impl Iterator<Item = &str> {
    sheet.split("<c ").skip(1).filter_map(|cell| {
        let (tag, _) = cell.split_once('>')?;
        let (_, place) = tag.split_once("r=\"")?;
        tag.contains("t=\"e\"").then(|| place.split('"').next())?
    })
}

fn check_zip(name: &str, bytes: &[u8]) -> Result<bool, String> {
    let broken = || format!("{name} does not open");
    let entries = files::zip_entries(bytes).ok_or_else(broken)?;
    if entries.is_empty() || entries.len() > MAX_INSIDE {
        return Err(format!("{name} must have 1 to {MAX_INSIDE} files"));
    }
    let (mut left, mut program) = (MAX_UNPACKED, false);
    for entry in &entries {
        let inside = &entry.name;
        let leaves = |part: &str| part.is_empty() || part == "..";
        // The name is written twice, and the program that opens it may use either.
        if !entry.has_one_name(bytes)
            || inside.contains(['\\', ':', '\0'])
            || inside.trim_end_matches('/').split('/').any(leaves)
        {
            return Err(format!("{name} has a file with a bad name"));
        }
        if inside.ends_with('/') {
            continue;
        }
        let content = entry.unpack(bytes, left).ok_or_else(broken)?;
        left -= content.len() as u64;
        if left == 0 {
            return Err(format!("{name} is too big inside"));
        }
        match ending(inside)? {
            "zip" => return Err(format!("{name} has another zip inside")),
            // Nobody worked out their formulas.
            "xlsx" => {
                return Err(format!(
                    "{name}: hand over spreadsheets apart, not in a zip"
                ));
            }
            ending => program |= check_content(inside, ending, &content)?,
        }
    }
    Ok(program)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::files::tests::zip_with;

    /// A spreadsheet whose only cell is this.
    pub fn sheet(cell: &str) -> Vec<u8> {
        zip_with(&[
            ("[Content_Types].xml", b"<Types/>"),
            ("xl/workbook.xml", b"<workbook/>"),
            ("xl/worksheets/sheet1.xml", cell.as_bytes()),
        ])
    }

    const GOOD: &str = r#"<c r="A1"><f>SUM(B1:B3)</f><v>2500</v></c>"#;

    #[test]
    fn accepts_what_it_says_it_is() {
        for (name, bytes, program) in [
            ("custos.xlsx", sheet(GOOD), false),
            ("gráfico (1).png", b"\x89PNG\r\n\x1a\n...".to_vec(), false),
            ("a.pdf", b"%PDF-1.7".to_vec(), false),
            ("a.csv", "país;1".into(), false),
            ("sort.py", b"print(1)".to_vec(), true),
            ("a.docx", zip_with(&[("word/document.xml", b"<w/>")]), false),
            (
                "all.zip",
                zip_with(&[("a/b.txt", b"x"), ("run.py", b"x")]),
                true,
            ),
        ] {
            assert_eq!(check(name, &bytes), Ok(program), "{name}");
        }
    }

    #[test]
    fn refuses_other_types_and_what_only_has_the_name() {
        let exe = b"MZ\x90\x00\x03".to_vec();
        for (name, bytes) in [
            ("a.exe", exe.clone()),
            ("a.xlsm", sheet(GOOD)),
            ("a.txt", exe.clone()),
            ("a.pdf", exe.clone()),
            ("a.png", exe.clone()),
            ("a.xlsx", exe),
            ("a.docx", sheet(GOOD)),
            ("a.pdf", b"%PDF-1.7 /OpenAction <</S/JavaScript>>".to_vec()),
            ("a.csv", Vec::new()),
            ("noending", b"x".to_vec()),
        ] {
            assert!(check(name, &bytes).is_err(), "{name}");
        }
    }

    #[test]
    fn refuses_what_an_office_file_brings_from_elsewhere() {
        let link = |kind: &str, mode: &str| {
            let text = format!(
                r#"<Relationships><Relationship Id="1" Type="{OFFICE}/{kind}" Target="http://x.test/hyperlink" {mode}/></Relationships>"#
            );
            let parts = [
                ("word/document.xml", &b"<w/>"[..]),
                ("word/_rels/a.xml.rels", text.as_bytes()),
            ];
            check("a.docx", &zip_with(&parts))
        };
        let outside = r#"TargetMode="External""#;
        assert_eq!(link("hyperlink", outside), Ok(false));
        assert_eq!(link("styles", ""), Ok(false));
        assert!(link("attachedTemplate", outside).is_err());
        assert!(link("image", "TargetMode='External'").is_err());
        assert!(link("image", r#"TargetMode="&#69;xternal""#).is_err());
        let twice = format!("xType=\"{OFFICE}/hyperlink\" {outside}");
        assert!(link("attachedTemplate", &twice).is_err());
        let field = b"<w:instrText>INCLUDEPICTURE \"http://x.test/a.png\"</w:instrText>";
        assert!(check("a.docx", &zip_with(&[("word/document.xml", field)])).is_err());
        let macros = zip_with(&[("xl/workbook.xml", b"<w/>"), ("xl/VBAPROJECT.BIN", b"x")]);
        assert!(check("a.xlsx", &macros).is_err());
    }

    #[test]
    fn refuses_a_pdf_that_hides_what_it_does() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;
        assert!(check("a.pdf", b"%PDF-1.7 <</S/J#61vaScript>>").is_err());
        let group = |text: &[u8]| {
            let mut packed = ZlibEncoder::new(Vec::new(), Compression::fast());
            packed.write_all(text).unwrap();
            let packed = packed.finish().unwrap();
            [
                b"%PDF-1.7 <</Type/ObjStm>> stream\n",
                &packed[..],
                b" endstream",
            ]
            .concat()
        };
        assert_eq!(check("a.pdf", &group(b"<</Type/Page>>")), Ok(false));
        assert!(check("a.pdf", &group(b"<</S/Launch>>")).is_err());
        assert!(check("a.pdf", b"%PDF-1.7 <</Type/ObjStm>> stream\nnot packed").is_err());
        let hidden = [&group(b"<</Type/Page>>")[..], b"<</Type/Obj#53tm>> stream"].concat();
        assert!(check("a.pdf", &hidden).is_err());
    }

    #[test]
    fn refuses_a_zip_with_more_files_than_it_says() {
        let mut bytes = zip_with(&[("a.txt", b"x"), ("run.exe", b"x")]);
        let end = files::position(&bytes, b"PK\x05\x06").unwrap();
        bytes[end + 10] = 1;
        assert!(check("a.zip", &bytes).is_err());
    }

    #[test]
    fn a_zip_has_no_spreadsheets_and_no_second_names() {
        let why = check("a.zip", &zip_with(&[("a.xlsx", &sheet(GOOD))])).unwrap_err();
        assert!(why.contains("apart"), "{why}");
        // Some programs read another name in the extra fields.
        let mut bytes = zip_with(&[("a.txt", b"up")]);
        let list = files::position(&bytes, b"PK\x01\x02").unwrap();
        bytes[list + 30] = 2;
        bytes.splice(list + 51..list + 51, *b"up");
        assert!(check("a.zip", &bytes).is_err());
    }

    #[test]
    fn a_csv_has_results_and_not_formulas() {
        for text in [
            "a,b\nTotal,=B2+B3",
            "=1+1",
            "a;\"=HYPERLINK(1)\"",
            "a\t=A1",
            "\u{feff}=A1",
            " =A1",
            "+1|' /C calc'!A0",
            "@SUM(1)",
        ] {
            let why = check("a.csv", text.as_bytes()).unwrap_err();
            assert!(why.contains("xlsx"), "{why}");
        }
        assert_eq!(check("a.csv", b"a,b\nx = 1,-5\n+55 11,@joe,-\n"), Ok(false));
    }

    #[test]
    fn refuses_a_name_that_is_a_path_or_a_trick() {
        let long = format!("{}.txt", "a".repeat(80));
        for name in [
            "../a.txt",
            "a/b.txt",
            "a\\b.txt",
            ".a.txt",
            "-a.txt",
            "a\u{202e}b.txt",
            &long,
        ] {
            assert!(check(name, b"x").is_err(), "{name}");
        }
    }

    #[test]
    fn refuses_macros_and_links_to_other_files() {
        for part in [
            "xl/vbaProject.bin",
            "xl/externalLinks/externalLink1.xml",
            "xl/embeddings/a.bin",
        ] {
            let bytes = zip_with(&[("xl/workbook.xml", b"<w/>"), (part, b"x")]);
            assert!(check("a.xlsx", &bytes).is_err(), "{part}");
        }
        let types = b"application/vnd.ms-excel.sheet.macroEnabled.main+xml";
        let bytes = zip_with(&[("xl/workbook.xml", b"<w/>"), ("[Content_Types].xml", types)]);
        assert!(check("a.xlsx", &bytes).is_err());
    }

    #[test]
    fn says_which_cells_have_an_error() {
        let cells = format!(r##"{GOOD}<c r="B6" s="1" t="e"><f>NOPE(1)</f><v>#NAME?</v></c>"##);
        let why = check("a.xlsx", &sheet(&cells)).unwrap_err();
        assert!(why.contains("sheet1 B6") && !why.contains("A1"), "{why}");
    }

    #[test]
    fn refuses_a_zip_with_something_forbidden() {
        for (inside, content) in [
            ("run.exe", &b"x"[..]),
            ("../out.txt", b"x"),
            ("/etc/x.txt", b"x"),
            ("a\\b.txt", b"x"),
            ("again.zip", b"x"),
            ("false.png", b"MZ"),
        ] {
            assert!(
                check("a.zip", &zip_with(&[(inside, content)])).is_err(),
                "{inside}"
            );
        }
        let many: Vec<_> = (0..51).map(|n| format!("{n}.txt")).collect();
        let many: Vec<_> = many.iter().map(|name| (name.as_str(), &b"x"[..])).collect();
        assert!(check("a.zip", &zip_with(&many)).is_err());
        assert!(check("a.zip", b"PK").is_err());
    }

    #[test]
    fn refuses_a_zip_that_grows_without_end() {
        let big = vec![b' '; 19 * 1024 * 1024];
        let all: Vec<_> = ["a.txt", "b.txt", "c.txt", "d.txt"]
            .map(|name| (name, &big[..]))
            .into();
        let why = check("a.zip", &zip_with(&all)).unwrap_err();
        assert!(why.contains("too big"), "{why}");
    }

    #[test]
    fn a_zip_with_two_names_for_one_file_is_refused() {
        let mut bytes = zip_with(&[("good.txt", b"x")]);
        // The first name is the one beside the content.
        bytes[30..38].copy_from_slice(b"evil.exe");
        assert!(check("a.zip", &bytes).is_err());
    }
}
