use std::io::{Cursor, Read, Write};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use furigana4epub_core::{Furigana, Options};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const FIXTURE: &[u8] = include_bytes!("fixtures/japanese.epub");
const FIXED_IDENTIFIER: &str = "https://example.com/epub?id=fixture&edition=1";

// The expected hashes were verified with SudachiDict Full V1 20261015.
#[test]
fn converts_with_optional_changes_disabled() -> Result<()> {
    check_hash(
        options_without_optional_changes(),
        "4d65edb91eae628e1cada24f7333c4ef9311b0a18c072dd29b096993cc897930",
    )
}

#[test]
fn overrides_existing_ruby() -> Result<()> {
    check_hash(
        Options {
            override_existing: true,
            ..options_without_optional_changes()
        },
        "f32d9efa645d5d91b3f74c16c67de6348c8222a16b8ce9624a9cf67103ecc49a",
    )
}

#[test]
fn highlights_injected_ruby() -> Result<()> {
    check_hash(
        Options {
            highlight_injected: true,
            ..options_without_optional_changes()
        },
        "a82d6b6c1ed7fd89ed04ad5a3c1d775f3440a1e3fe118952ca2bf51029a6c87b",
    )
}

#[test]
fn changes_primary_identifier() -> Result<()> {
    check_hash(
        Options {
            identifier: Some(FIXED_IDENTIFIER),
            ..options_without_optional_changes()
        },
        "c1370343e4b335bfafe95d2fa74acb6d60a3e034cef755b474aaa1a811f0fe59",
    )
}

#[test]
fn combines_override_with_custom_highlight_and_identifier() -> Result<()> {
    check_hash(
        Options {
            override_existing: true,
            highlight_injected: true,
            highlight_color: Some("#2563eb"),
            new_identifier: true,
            identifier: Some(FIXED_IDENTIFIER),
            ..options_without_optional_changes()
        },
        "2d858bf774564ef45ddf534d865dcc48f62ab2ea472232dab90cc80a6898dd69",
    )
}

#[test]
fn skips_words_from_multiple_wordlists() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let first = directory.path().join("first.txt");
    let second = directory.path().join("second.txt");
    std::fs::write(&first, "\u{feff} 寿司 \r\n\r\n東京\r\n")?;
    std::fs::write(&second, "食べる\n")?;

    let converted = converter()?.convert_epub(
        FIXTURE,
        Options {
            ignore_wordlists: &[first, second],
            override_existing: true,
            ..options_without_optional_changes()
        },
    )?;
    let mut archive = ZipArchive::new(Cursor::new(converted))?;
    let mut chapter = String::new();
    archive
        .by_name("EPUB/Text/第1章.xhtml")?
        .read_to_string(&mut chapter)?;

    assert!(chapter.contains("<p>寿司を食べた。"));
    assert!(chapter.contains("<ruby id=\"existing\">東京<rp>(</rp><rt>とうけい</rt>"));
    assert!(chapter.contains("<ruby class=\"furigana4epub\">漢字<rt>かんじ</rt></ruby>"));
    Ok(())
}

#[test]
fn prefers_publisher_name_readings_across_chapters() -> Result<()> {
    let epub = two_chapter_epub(
        "<p>山田太郎は東京から京都と大阪と横浜へ行き、寿司を食べた。</p>",
        concat!(
            "<p><ruby>山田<rt>やまだ</rt>太郎<rt>ひろ</rt></ruby>",
            "<ruby><rb>東</rb><rb>京</rb><rp>(</rp><rt>トウ</rt><rt>ケイ</rt><rp>)</rp></ruby>",
            "<ruby>東京<rt>とうけい</rt></ruby>",
            "<ruby>京都<rt>きょうのみやこ</rt></ruby><ruby>京都<rt>みやこ</rt></ruby>",
            "<ruby class=\"furigana4epub\">横浜<rt>よこは</rt></ruby>",
            "<ruby>寿司<rt>おすし</rt></ruby></p>",
        ),
    )?;
    let options = Options {
        reuse_book_readings: true,
        ..options_without_optional_changes()
    };
    let converted = converter()?.convert_epub(&epub, options)?;
    let first = read_chapter(&converted, "first.xhtml")?;
    assert!(first.contains(">山田太郎<rt>やまだひろ</rt>"), "{first}");
    assert!(first.contains(">東京<rt>とうけい</rt>"), "{first}");
    assert!(first.contains(">京都<rt>きょうと</rt>"), "{first}");
    assert!(first.contains(">大阪<rt>おおさか</rt>"), "{first}");
    assert!(first.contains(">横浜<rt>よこはま</rt>"), "{first}");
    assert!(first.contains(">寿司<rt>すし</rt>"), "{first}");

    let overridden = converter()?.convert_epub(
        &epub,
        Options {
            override_existing: true,
            ..options
        },
    )?;
    assert_eq!(read_chapter(&overridden, "first.xhtml")?, first);
    let second = read_chapter(&overridden, "second.xhtml")?;
    assert!(second.contains("<ruby>山田<rt>やまだ</rt>太郎<rt>ひろ</rt></ruby>"));
    assert!(second.contains("<ruby>京都<rt>みやこ</rt></ruby>"));
    assert!(!second.contains("<rt>おすし</rt>"));

    let dictionary_readings =
        converter()?.convert_epub(&epub, options_without_optional_changes())?;
    let first = read_chapter(&dictionary_readings, "first.xhtml")?;
    assert!(first.contains(">東京<rt>とうきょう</rt>"), "{first}");

    let directory = tempfile::tempdir()?;
    let wordlist = directory.path().join("words.txt");
    std::fs::write(&wordlist, "東京\n")?;
    let ignored = converter()?.convert_epub(
        &epub,
        Options {
            ignore_wordlists: &[wordlist],
            ..options
        },
    )?;
    let first = read_chapter(&ignored, "first.xhtml")?;
    assert!(first.contains("は東京から"), "{first}");
    Ok(())
}

#[test]
fn reuses_adjacent_ruby_with_different_kanji_groupings() -> Result<()> {
    let publisher_ruby = concat!(
        "<ruby><rb>明日</rb><rt>あす</rt></ruby>",
        "<ruby><rb>葉</rb><rt>は</rt><rb>院</rb><rt>いん</rt></ruby>"
    );
    let epub = two_chapter_epub("<p>明日葉院。</p>", &format!("<p>{publisher_ruby}</p>"))?;
    let converted = converter()?.convert_epub(
        &epub,
        Options {
            reuse_book_readings: true,
            override_existing: true,
            ..options_without_optional_changes()
        },
    )?;

    let first = read_chapter(&converted, "first.xhtml")?;
    assert!(first.contains(">明日葉院<rt>あすはいん</rt>"), "{first}");
    let second = read_chapter(&converted, "second.xhtml")?;
    assert!(second.contains(publisher_ruby), "{second}");
    Ok(())
}

fn two_chapter_epub(first: &str, second: &str) -> Result<Vec<u8>> {
    let container = r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
        <rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles>
    </container>"#;
    let package = r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="book">
        <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:identifier id="book">book</dc:identifier><dc:title>Test</dc:title><dc:language>ja</dc:language>
        </metadata>
        <manifest>
            <item id="first" href="first.xhtml" media-type="application/xhtml+xml"/>
            <item id="second" href="second.xhtml" media-type="application/xhtml+xml"/>
        </manifest>
        <spine><itemref idref="first"/><itemref idref="second"/></spine>
    </package>"#;
    let chapter = |body| {
        format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Chapter</title></head><body>{body}</body></html>"
        )
    };
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let files = [
        ("mimetype", "application/epub+zip"),
        ("META-INF/container.xml", container),
        ("book.opf", package),
        ("first.xhtml", &chapter(first)),
        ("second.xhtml", &chapter(second)),
    ];
    for (filename, content) in files {
        zip.start_file(
            filename,
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )?;
        zip.write_all(content.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

fn read_chapter(epub: &[u8], path: &str) -> Result<String> {
    let mut archive = ZipArchive::new(Cursor::new(epub))?;
    let mut chapter = String::new();
    archive.by_name(path)?.read_to_string(&mut chapter)?;
    Ok(chapter)
}

fn options_without_optional_changes() -> Options<'static> {
    Options {
        reuse_book_readings: false,
        highlight_injected: false,
        new_identifier: false,
        ..Options::default()
    }
}

fn check_hash(options: Options<'_>, expected: &str) -> Result<()> {
    let converted = converter()?.convert_epub(FIXTURE, options)?;
    let actual: String = Sha256::digest(converted)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(actual, expected);
    Ok(())
}

fn converter() -> Result<&'static Furigana> {
    static CONVERTER: OnceLock<Result<Furigana>> = OnceLock::new();
    CONVERTER
        .get_or_init(|| match std::env::var_os("SUDACHI_DICT_PATH") {
            Some(path) => Furigana::new(path),
            None => Furigana::from_default_dictionary().context(
                "run furigana4epub update-dict or set SUDACHI_DICT_PATH to a local dictionary",
            ),
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error:#}"))
}
