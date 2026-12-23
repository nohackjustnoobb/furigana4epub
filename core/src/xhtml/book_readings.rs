use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use std::ops::Bound::{Included, Unbounded};

use anyhow::Result;
use roxmltree::{Node, NodeId};
use sudachi::analysis::mlist::MorphemeList;
use sudachi::analysis::morpheme::Morpheme;
use sudachi::analysis::{Mode, Tokenize};
use sudachi::dic::dictionary::JapaneseDictionary;
use sudachi::dic::subset::InfoSubset;

use super::{
    MAX_TOKENIZER_INPUT, Tokenizer, XHTML, hiragana, is_generated_ruby, is_kana_reading, xhtml_body,
};
use crate::{is_kanji, parse_xml};

#[derive(Default)]
pub(crate) struct BookReadings {
    readings: BTreeMap<String, Reading>,
}

struct Reading {
    // None marks a spelling with conflicting readings in the book.
    kana: Option<String>,
    in_dictionary: bool,
    direct: bool,
}

impl Reading {
    fn applies(&self, all_names: bool, has_oov: bool, single_dictionary_token: bool) -> bool {
        // A kanji span can supply a whole reading even when Sudachi splits it into known words.
        all_names || (!self.in_dictionary && !single_dictionary_token && (self.direct || has_oov))
    }
}

impl BookReadings {
    pub(crate) fn collect(&mut self, source: &str, dictionary: &JapaneseDictionary) -> Result<()> {
        let doc = parse_xml(source)?;
        let body = xhtml_body(doc.root_element())?;
        let mut lookup = MorphemeList::empty(dictionary);
        for group in ruby_groups(body) {
            for span in reading_spans(&group) {
                if let Some((base, kana, all_kanji)) = combined_reading(span) {
                    self.record(base, kana, all_kanji, &mut lookup)?;
                }
            }
            for (base, kana) in group.into_iter().flat_map(|ruby| ruby.parts) {
                self.record(base, kana, true, &mut lookup)?;
            }
        }
        Ok(())
    }

    fn record(
        &mut self,
        base: String,
        kana: String,
        direct: bool,
        lookup: &mut MorphemeList<&JapaneseDictionary>,
    ) -> Result<()> {
        if base.len() > MAX_TOKENIZER_INPUT || !base.chars().any(is_kanji) {
            return Ok(());
        }
        match self.readings.entry(base) {
            Entry::Occupied(mut entry) => {
                let current = entry.get_mut();
                if current.kana.as_deref() != Some(kana.as_str()) {
                    current.kana = None;
                }
                current.direct |= direct;
            }
            Entry::Vacant(entry) => {
                lookup.clear();
                let in_dictionary = lookup.lookup(entry.key(), InfoSubset::empty())? > 0;
                entry.insert(Reading {
                    kana: Some(kana),
                    in_dictionary,
                    direct,
                });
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
        let mut all_names = true;
        let mut has_oov = false;
        for i in index..morphemes.len() {
            let morpheme = morphemes.get(i);
            if morpheme.begin() != end
                || morpheme.end() <= end
                || ignored_words.contains(&text[end..morpheme.end()])
                || ignored_words.contains(morpheme.dictionary_form())
            {
                break;
            }
            end = morpheme.end();
            // A full name or an unlisted compound can span several Sudachi tokens.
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
            all_names &= is_name(&morpheme);
            has_oov |= morpheme.is_oov();
            if base == surface
                && reading.applies(all_names, has_oov, i == index && !has_oov)
                && !ignored_words.contains(surface)
                && let Some(kana) = &reading.kana
            {
                preferred = Some((end, kana.as_str()));
            }
        }
        preferred
    }

    pub(super) fn preserved_nodes(
        &self,
        body: Node<'_, '_>,
        tokenizer: &Tokenizer<'_>,
    ) -> Result<HashSet<NodeId>> {
        let mut preserved = HashSet::new();
        for group in ruby_groups(body) {
            for span in reading_spans(&group) {
                if let Some((base, _, _)) = combined_reading(span)
                    && self.preserves_base(&base, tokenizer)?
                {
                    preserved.extend(span.iter().map(|ruby| ruby.node.id()));
                    if span.len() == group.len() {
                        break;
                    }
                }
            }
            for ruby in group {
                if preserved.contains(&ruby.node.id()) {
                    continue;
                }
                for (base, _) in ruby.parts {
                    if self.preserves_base(&base, tokenizer)? {
                        preserved.insert(ruby.node.id());
                        break;
                    }
                }
            }
        }
        Ok(preserved)
    }

    fn preserves_base(&self, base: &str, tokenizer: &Tokenizer<'_>) -> Result<bool> {
        let Some(reading) = self.readings.get(base) else {
            return Ok(false);
        };
        let morphemes = tokenizer.tokenize(base, Mode::C, false)?;
        let all_names =
            !morphemes.is_empty() && morphemes.iter().all(|morpheme| is_name(&morpheme));
        let has_oov = morphemes.iter().any(|morpheme| morpheme.is_oov());
        Ok(reading.applies(all_names, has_oov, morphemes.len() == 1 && !has_oov))
    }
}

fn is_name(morpheme: &Morpheme<'_, &JapaneseDictionary>) -> bool {
    let pos = morpheme.part_of_speech();
    pos[0] == "名詞" && pos[1] == "固有名詞" && matches!(pos[2].as_str(), "人名" | "地名")
}

struct RubyAnnotation<'a, 'input> {
    node: Node<'a, 'input>,
    parts: Vec<(String, String)>,
    complete: bool,
}

impl RubyAnnotation<'_, '_> {
    fn covers_kanji(&self) -> bool {
        self.complete && self.parts.iter().all(|(base, _)| is_kanji_text(base))
    }

    fn covers_single_kanji(&self) -> bool {
        self.complete
            && matches!(self.parts.as_slice(), [(base, _)] if base.chars().count() == 1 && is_kanji_text(base))
    }
}

fn is_kanji_text(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_kanji)
}

fn ruby_groups<'a, 'input>(
    body: Node<'a, 'input>,
) -> impl Iterator<Item = Vec<RubyAnnotation<'a, 'input>>> {
    let mut ruby = body.descendants().filter_map(ruby_annotation).peekable();
    std::iter::from_fn(move || {
        let first = ruby.next()?;
        let mut last = first.node;
        let covers_kanji = first.covers_kanji();
        let mut group = vec![first];
        if covers_kanji {
            while let Some(next) =
                ruby.next_if(|next| last.next_sibling() == Some(next.node) && next.covers_kanji())
            {
                last = next.node;
                group.push(next);
            }
        }
        Some(group)
    })
}

fn reading_spans<'group, 'a, 'input>(
    group: &'group [RubyAnnotation<'a, 'input>],
) -> impl Iterator<Item = &'group [RubyAnnotation<'a, 'input>]> {
    // Keep readings from individual elements and runs of one-kanji ruby within the full span.
    let shorter_spans = group
        .chunk_by(|left, right| left.covers_single_kanji() && right.covers_single_kanji())
        .filter(move |span| span.len() < group.len());
    std::iter::once(group).chain(shorter_spans)
}

fn combined_reading(group: &[RubyAnnotation<'_, '_>]) -> Option<(String, String, bool)> {
    let parts = group.iter().flat_map(|ruby| &ruby.parts);
    parts.clone().nth(1)?;
    let all_kanji = parts.clone().all(|(base, _)| is_kanji_text(base));
    let (base, kana) = parts
        .map(|(base, kana)| (base.as_str(), kana.as_str()))
        .unzip();
    Some((base, kana, all_kanji))
}

fn ruby_annotation<'a, 'input>(ruby: Node<'a, 'input>) -> Option<RubyAnnotation<'a, 'input>> {
    if !ruby.has_tag_name((XHTML, "ruby")) || is_generated_ruby(ruby) {
        return None;
    }
    // A nested ruby or a separate annotation layer may give a different reading.
    if ruby
        .descendants()
        .skip(1)
        .any(|node| node.has_tag_name((XHTML, "ruby")) || node.has_tag_name((XHTML, "rtc")))
    {
        return None;
    }

    let mut parts = Vec::new();
    let mut bases = Vec::<String>::new();
    let mut annotations = Vec::new();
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
            if annotations.len() >= bases.len() || !is_kana_reading(&kana) {
                return None;
            }
            annotations.push(kana);
        } else if !text.trim().is_empty() {
            if !annotations.is_empty() {
                append_ruby_group(&mut parts, &mut bases, &mut annotations)?;
            }
            if child.has_tag_name((XHTML, "rb")) {
                bases.push(text.trim().to_owned());
            } else if let Some(base) = bases.last_mut() {
                base.push_str(&text);
            } else {
                bases.push(text);
            }
        }
    }
    if !annotations.is_empty() {
        append_ruby_group(&mut parts, &mut bases, &mut annotations)?;
    }
    (!parts.is_empty()).then_some(RubyAnnotation {
        node: ruby,
        parts,
        complete: bases.is_empty(),
    })
}

fn append_ruby_group(
    parts: &mut Vec<(String, String)>,
    bases: &mut Vec<String>,
    annotations: &mut Vec<String>,
) -> Option<()> {
    // Multiple explicit rb elements can share one rt or have one rt apiece.
    if annotations.len() == 1 {
        parts.push((bases.concat().trim().to_owned(), annotations.pop()?));
        bases.clear();
    } else if !annotations.is_empty() && annotations.len() == bases.len() {
        parts.extend(bases.drain(..).zip(annotations.drain(..)));
    } else {
        return None;
    }
    Some(())
}
