//! What a mail's HTML holds that is of use: its words, and booking data as JSON-LD or microdata.
//! Nothing is rendered and nothing it names is loaded. Read token by token, so that no nesting
//! can make it slow or deep.

use std::cell::RefCell;
use std::time::Instant;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use serde_json::{Map, Value};

const MAX_TEXT: usize = 40_000;
const MAX_JSON: usize = 128 * 1024;
const MAX_SCRIPTS: usize = 10;
const MAX_DEPTH: usize = 64;
const MAX_ITEMS: usize = 40;
const MAX_VALUE: usize = 500;
const PIECE: usize = 8 * 1024;

#[derive(Default)]
pub(crate) struct Page {
    pub text: String,
    /// JSON-LD, and microdata written the same way.
    pub data: Vec<Value>,
}

/// An open element.
#[derive(Default)]
struct Open {
    name: String,
    /// The property its words are the value of.
    property: Option<(String, String)>,
    /// It is an item of microdata, and belongs to this property of the item around it.
    item: Option<(Option<String>, Map<String, Value>)>,
    hidden: bool,
}

#[derive(Default)]
struct Reading {
    page: Page,
    open: Vec<Open>,
    items: usize,
    scripts: usize,
    /// Inside a script: whether it is JSON-LD, and what it holds.
    script: Option<(bool, String)>,
}

fn attribute<'a>(tag: &'a Tag, name: &str) -> Option<&'a str> {
    tag.attrs
        .iter()
        .find(|a| &*a.name.local == name)
        .map(|a| &*a.value)
}

fn clipped(text: &str) -> String {
    text.chars().take(MAX_VALUE).collect()
}

impl Reading {
    /// Sets a property of the innermost item.
    fn set(&mut self, name: &str, value: Value) {
        if let Some((_, item)) = self.open.iter_mut().rev().find_map(|o| o.item.as_mut()) {
            item.entry(name.to_owned()).or_insert(value);
        }
    }

    fn close(&mut self) {
        let Some(element) = self.open.pop() else {
            return;
        };
        if let Some((name, value)) = element.property {
            let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
            self.set(&name, Value::String(value));
        }
        match element.item {
            Some((Some(property), item)) => self.set(&property, Value::Object(item)),
            Some((None, item)) => self.page.data.push(Value::Object(item)),
            None => {}
        }
    }

    fn words(&mut self, text: &str) {
        if self.open.iter().any(|o| o.hidden) {
            return;
        }
        for element in &mut self.open {
            if let Some((_, value)) = &mut element.property
                && value.len() < MAX_VALUE
            {
                value.push_str(&clipped(text));
            }
        }
        if self.page.text.len() < MAX_TEXT {
            self.page.text.extend(text.chars().take(MAX_TEXT));
        }
    }

    fn start(&mut self, tag: &Tag) {
        let name: &str = &tag.name;
        if matches!(
            name,
            "br" | "p" | "div" | "tr" | "li" | "table" | "h1" | "h2" | "h3" | "blockquote"
        ) {
            self.words("\n");
        } else if name == "td" {
            self.words(" ");
        }
        let void = tag.self_closing
            || matches!(
                name,
                "area"
                    | "base"
                    | "br"
                    | "col"
                    | "embed"
                    | "hr"
                    | "img"
                    | "input"
                    | "link"
                    | "meta"
                    | "source"
                    | "track"
                    | "wbr"
            );
        let property = attribute(tag, "itemprop").map(clipped);
        let mut element = Open {
            name: name.to_owned(),
            hidden: matches!(name, "style" | "head" | "title" | "blockquote"),
            ..Open::default()
        };
        if attribute(tag, "itemscope").is_some() && self.items < MAX_ITEMS && !void {
            self.items += 1;
            let mut item = Map::new();
            if let Some(kind) = attribute(tag, "itemtype") {
                let kind = kind.trim().trim_end_matches('/');
                let last = kind.rsplit('/').next().unwrap_or_default();
                item.insert("@type".to_owned(), Value::String(clipped(last)));
            }
            element.item = Some((property, item));
        } else if let Some(property) = property {
            let written = ["content", "datetime", "href"]
                .iter()
                .find_map(|a| attribute(tag, a));
            match written {
                Some(value) => self.set(&property, Value::String(clipped(value))),
                None if !void => element.property = Some((property, String::new())),
                None => {}
            }
        }
        if !void && self.open.len() < MAX_DEPTH {
            self.open.push(element);
        }
    }

    fn end(&mut self, name: &str) {
        if let Some(at) = self.open.iter().rposition(|o| o.name == name) {
            while self.open.len() > at {
                self.close();
            }
        }
    }
}

struct Sink(RefCell<Reading>);

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut reading = self.0.borrow_mut();
        match token {
            Token::TagToken(tag) => {
                let name: &str = &tag.name;
                match (tag.kind, name) {
                    (TagKind::StartTag, "script") => {
                        let json = attribute(&tag, "type")
                            .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/ld+json"))
                            && reading.scripts < MAX_SCRIPTS;
                        reading.script = Some((json, String::new()));
                        return TokenSinkResult::RawData(RawKind::ScriptData);
                    }
                    (TagKind::EndTag, "script") => {
                        if let Some((true, text)) = reading.script.take() {
                            reading.scripts += 1;
                            if let Ok(value) = serde_json::from_str(&text) {
                                reading.page.data.push(value);
                            }
                        }
                    }
                    (TagKind::StartTag, "style") => {
                        reading.start(&tag);
                        return TokenSinkResult::RawData(RawKind::Rawtext);
                    }
                    (TagKind::StartTag, _) => reading.start(&tag),
                    (TagKind::EndTag, _) => reading.end(name),
                }
            }
            Token::CharacterTokens(text) => match &mut reading.script {
                Some((true, script)) => {
                    if script.len() + text.len() <= MAX_JSON {
                        script.push_str(&text);
                    }
                }
                Some((false, _)) => {}
                None => reading.words(&text),
            },
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

/// Reads until `until` at the latest.
pub(crate) fn read(source: &str, until: Instant) -> Page {
    let tokenizer = Tokenizer::new(Sink(RefCell::default()), TokenizerOpts::default());
    let queue = BufferQueue::default();
    let mut rest = source;
    while !rest.is_empty() && Instant::now() < until {
        let mut at = rest.len().min(PIECE);
        while !rest.is_char_boundary(at) {
            at += 1;
        }
        let (piece, later) = rest.split_at(at);
        rest = later;
        queue.push_back(StrTendril::from_slice(piece));
        let _ = tokenizer.feed(&queue);
    }
    tokenizer.end();
    let mut reading = tokenizer.sink.0.into_inner();
    while !reading.open.is_empty() {
        reading.close();
    }
    reading.page
}
