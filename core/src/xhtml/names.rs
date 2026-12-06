use std::collections::{BTreeMap, HashSet};
use std::ops::Bound::{Included, Unbounded};

use anyhow::Result;
use roxmltree::Node;
use sudachi::analysis::mlist::MorphemeList;
use sudachi::analysis::morpheme::Morpheme;
use sudachi::analysis::{Mode, Tokenize};
use sudachi::dic::dictionary::JapaneseDictionary;

use super::{
    MAX_TOKENIZER_INPUT, Tokenizer, XHTML, hiragana, is_generated_ruby, is_kana_reading, xhtml_body,
};
use crate::{is_kanji, parse_xml};

#[derive(Default)]
pub(crate) struct NameReadings {
    // None marks a spelling with conflicting readings in the book.
    readings: BTreeMap<String, Option<String>>,
}

impl NameReadings {
    pub(crate) fn collect(&mut self, source: &str) -> Result<()> {
        let doc = parse_xml(source)?;
        let body = xhtml_body(doc.root_element())?;
        for node in body.descendants() {
            if !node.has_tag_name((XHTML, "ruby")) || is_generated_ruby(node) {
                continue;
            }
            if let Some((base, reading)) = ruby_reading(node) {
                self.readings
                    .entry(base)
                    .and_modify(|current| {
                        if current.as_deref() != Some(&reading) {
                            *current = None;
                        }
                    })
                    .or_insert(Some(reading));
            }
        }
        Ok(())
    }

    pub(super) fn preferred(
        &self,
        text: &str,
        morphemes: &MorphemeList<&JapaneseDictionary>,
        index: usize,
        ignored_words: &HashSet<String>,
    ) -> Option<(usize, &str)> {
        if self.readings.is_empty() {
            return None;
        }
        let start = morphemes.get(index).begin();
        let mut end = start;
        let mut preferred = None;
        for i in index..morphemes.len() {
            let morpheme = morphemes.get(i);
            if morpheme.begin() != end
                || morpheme.end() <= end
                || !is_name(&morpheme)
                || ignored_words.contains(&text[end..morpheme.end()])
                || ignored_words.contains(morpheme.dictionary_form())
            {
                break;
            }
            end = morpheme.end();
            // Sudachi may split a full name into several tokens.
            let surface = &text[start..end];
            let Some((base, reading)) = self
                .readings
                .range::<str, _>((Included(surface), Unbounded))
                .next()
            else {
                break;
            };
            if !base.starts_with(surface) {
                break;
            }
            if base == surface
                && let Some(reading) = reading
            {
                preferred = Some((end, reading.as_str()));
            }
        }
        preferred
    }
}

pub(super) fn has_publisher_name_reading(
    node: Node<'_, '_>,
    tokenizer: &Tokenizer<'_>,
) -> Result<bool> {
    let Some((base, _)) = ruby_reading(node) else {
        return Ok(false);
    };
    let morphemes = tokenizer.tokenize(&base, Mode::C, false)?;
    Ok(!morphemes.is_empty() && morphemes.iter().all(|morpheme| is_name(&morpheme)))
}

fn is_name(morpheme: &Morpheme<'_, &JapaneseDictionary>) -> bool {
    let pos = morpheme.part_of_speech();
    pos[0] == "名詞" && pos[1] == "固有名詞" && matches!(pos[2].as_str(), "人名" | "地名")
}

fn ruby_reading(ruby: Node<'_, '_>) -> Option<(String, String)> {
    // A nested ruby or a separate annotation layer may give a different reading.
    if ruby
        .descendants()
        .skip(1)
        .any(|node| node.has_tag_name((XHTML, "ruby")) || node.has_tag_name((XHTML, "rtc")))
    {
        return None;
    }

    let mut base = String::new();
    let mut reading = String::new();
    let mut base_segments = 0;
    let mut annotated_segments = 0;
    for child in ruby.children() {
        if child.has_tag_name((XHTML, "rp")) {
            continue;
        }
        let text: String = child
            .descendants()
            .filter(|node| node.is_text())
            .filter_map(|node| node.text())
            .collect();
        if child.has_tag_name((XHTML, "rt")) {
            let kana = hiragana(text.trim());
            annotated_segments += 1;
            if annotated_segments > base_segments || !is_kana_reading(&kana) {
                return None;
            }
            reading.push_str(&kana);
        } else if !text.trim().is_empty() {
            if annotated_segments > 0 {
                if annotated_segments != 1 && annotated_segments != base_segments {
                    return None;
                }
                base_segments = 0;
                annotated_segments = 0;
            }
            // Multiple explicit rb elements can share one rt or have one rt apiece.
            if child.has_tag_name((XHTML, "rb")) {
                base_segments += 1;
                base.push_str(text.trim());
            } else {
                base_segments = base_segments.max(1);
                base.push_str(&text);
            }
        }
    }
    let base = base.trim();
    ((annotated_segments == 1 || annotated_segments == base_segments)
        && annotated_segments != 0
        && base.len() <= MAX_TOKENIZER_INPUT
        && base.chars().any(is_kanji))
    .then(|| (base.to_owned(), reading))
}
