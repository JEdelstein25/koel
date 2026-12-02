//! Port of phanan/poddle 1.2.6 (`PhanAn\Poddle\Poddle`), the podcast feed parser koel subscribes
//! to and refreshes podcasts with. The values serialize to the JSON poddle's `toJson` writes, which
//! koel stores in `podcasts.categories`, `podcasts.metadata` and `songs.episode_metadata`.
//!
//! Poddle reads a feed two ways, and so does this port:
//!
//! - The channel through XPath (`/rss/channel/...`) on the document with its default namespace
//!   removed. A query's prefix (`itunes:`, `podcast:`, `atom:`) must be declared on `<rss>`, or the
//!   query finds nothing, and it matches elements by that namespace, whatever prefix they carry.
//!   Each lookup that fails, including on XML that doesn't parse, is an empty value.
//! - The episodes and the raw `rss.channel.pubDate` and `rss.channel.lastBuildDate` values through
//!   saloonphp/xml-wrangler's reader, which matches elements by the name as written (`item`, then
//!   children such as `itunes:duration`), turns repeated children into a list and drops an element's
//!   text when it has children. A path matches any element under an `rss`, then a `channel`, with
//!   no element of its own name in between: `rss.channel.pubDate` finds the first item's `pubDate`
//!   when the channel has none.
//!
//! Episodes read as poddle reads them: whitespace is kept, `itunes:explicit` is `"true"` and
//! `itunes:block` is `"yes"`, and an item missing its title, guid or enclosure, or with a value
//! poddle can't read (a pubDate that isn't RFC 2822, a duration that isn't a number, a transcript
//! without a type, a repeated `link`), fails.

use std::fmt;

use roxmltree::{Document, Node, ParsingOptions};
use serde::Serialize;

use crate::helpers::{json_encode, php};
use crate::models::{Category, ChannelMetadata, Funding, PodcastType, Txt};
use crate::values::{EpisodeMetadata, EpisodeType, Transcript, parse_date, parse_duration_text};

/// A feed's XML, decoded to UTF-8 from the encoding it declares.
pub struct PodcastFeed {
    /// `None` when the bytes don't decode, which libxml rejects as it does XML that doesn't parse.
    xml: Option<String>,
}

/// What poddle throws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedError {
    /// The XML doesn't parse, which fails reading episodes and raw values but not the channel.
    Malformed(String),
    /// An `<itunes:category>` without `text`, or whose subcategory poddle can't read.
    InvalidCategory,
    InvalidFunding,
    InvalidTxt,
    /// An `<item>` poddle can't read (`InvalidEpisodeElementException`).
    InvalidEpisode,
    /// A raw channel value is an element with children rather than text.
    NotText,
}

impl fmt::Display for FeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let element = |f: &mut fmt::Formatter<'_>, name: &str, anchor: &str| {
            write!(
                f,
                "Invalid {name} element. A valid {name} element must conform to the specifications at \
                 https://github.com/Podcast-Standards-Project/PSP-1-Podcast-RSS-Specification#{anchor}."
            )
        };

        match self {
            Self::Malformed(reason) => write!(f, "The feed isn't valid XML: {reason}"),
            Self::InvalidCategory => element(f, "<itunes:category>", "itunescategory"),
            Self::InvalidFunding => element(f, "<podcast:funding>", "channel-podcast-funding"),
            Self::InvalidTxt => element(f, "<podcast:txt>", "podcasttxt"),
            Self::InvalidEpisode => element(f, "<item>", "required-item-elements"),
            Self::NotText => write!(f, "The channel value is not text."),
        }
    }
}

impl std::error::Error for FeedError {}

/// Poddle's `Channel`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Channel {
    /// The `atom:link` `href`.
    pub url: String,
    /// The same as `url`.
    pub atom_link: String,
    pub title: String,
    pub description: String,
    pub link: String,
    pub language: String,
    pub categories: Vec<Category>,
    /// `itunes:explicit` is `"yes"`.
    pub explicit: bool,
    /// The `itunes:image` `href`.
    pub image: String,
    pub metadata: ChannelMetadata,
}

/// Poddle's `Episode`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Episode {
    pub title: String,
    pub guid: EpisodeGuid,
    pub enclosure: Enclosure,
    pub metadata: EpisodeMetadata,
}

/// Poddle's `EpisodeGuid`; koel stores its `value` in `songs.episode_guid`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EpisodeGuid {
    pub value: String,
    pub is_perma_link: bool,
}

/// Poddle's `Enclosure`: the episode's audio, whose `url` koel stores as the song's path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Enclosure {
    pub url: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub length: i64,
}

impl Channel {
    /// `$channel->toJson()`.
    pub fn to_json(&self) -> String {
        to_json(self)
    }
}

impl Episode {
    /// `$episode->toJson()`.
    pub fn to_json(&self) -> String {
        to_json(self)
    }
}

fn to_json(value: &impl Serialize) -> String {
    json_encode(&serde_json::to_value(value).expect("poddle values serialize"))
}

impl PodcastFeed {
    /// The feed as fetched. libxml decodes it from a byte order mark or the encoding its XML
    /// declaration names, and UTF-8 otherwise.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self { xml: decode(bytes) }
    }

    fn document(&self) -> Result<Document<'_>, FeedError> {
        let xml = self
            .xml
            .as_deref()
            .ok_or_else(|| FeedError::Malformed("the bytes don't match the declared encoding".into()))?;
        let options = ParsingOptions {
            allow_dtd: true,
            ..ParsingOptions::default()
        };

        Document::parse_with_options(xml, options).map_err(|error| FeedError::Malformed(error.to_string()))
    }

    /// `getChannel()`.
    pub fn channel(&self) -> Result<Channel, FeedError> {
        let document = self.document().ok();
        let channel = ChannelQuery {
            document: document.as_ref(),
        };
        let url = channel.attribute("atom:link", "href").unwrap_or_default();

        Ok(Channel {
            atom_link: url.clone(),
            url,
            title: channel.value("title").unwrap_or_default(),
            description: channel.value("description").unwrap_or_default(),
            link: channel.value("link").unwrap_or_default(),
            language: channel.value("language").unwrap_or_default(),
            categories: channel
                .elements("itunes:category")
                .into_iter()
                .map(category)
                .collect::<Result<_, _>>()?,
            explicit: channel.value("itunes:explicit").as_deref() == Some("yes"),
            image: channel.attribute("itunes:image", "href").unwrap_or_default(),
            metadata: ChannelMetadata {
                locked: channel.value("podcast:locked").as_deref() == Some("yes"),
                guid: channel.value("podcast:guid"),
                author: channel.value("itunes:author"),
                copyright: channel.value("copyright"),
                txts: channel
                    .elements("podcast:txt")
                    .into_iter()
                    .map(txt)
                    .collect::<Result<_, _>>()?,
                fundings: channel
                    .elements("podcast:funding")
                    .into_iter()
                    .map(funding)
                    .collect::<Result<_, _>>()?,
                kind: match channel.value("itunes:type").as_deref() {
                    Some("episodic") => Some(PodcastType::Episodic),
                    Some("serial") => Some(PodcastType::Serial),
                    _ => None,
                },
                complete: channel.value("itunes:complete").as_deref() == Some("yes"),
            },
        })
    }

    /// `getEpisodes($ignoreInvalids)`: every `rss.channel.item`, in order. Invalid items are left
    /// out when `ignore_invalids`, and fail the call otherwise.
    pub fn episodes(&self, ignore_invalids: bool) -> Result<Vec<Episode>, FeedError> {
        let document = self.document()?;
        let mut episodes = Vec::new();

        for item in reader_matches(&document, &["rss", "channel", "item"]) {
            match episode(&Element::decode(item)) {
                Some(episode) => episodes.push(episode),
                None if ignore_invalids => {}
                None => return Err(FeedError::InvalidEpisode),
            }
        }

        Ok(episodes)
    }

    /// `$poddle->xmlReader->value('rss.channel.<name>')->first()`, such as the `pubDate` and
    /// `lastBuildDate` refreshPodcast compares with the last sync (see [`php_date::parse`]).
    ///
    /// [`php_date::parse`]: crate::helpers::php_date::parse
    pub fn channel_value(&self, name: &str) -> Result<Option<String>, FeedError> {
        let document = self.document()?;
        let path = ["rss", "channel", name];
        let Some(node) = reader_matches(&document, &path).next() else {
            return Ok(None);
        };

        match Element::decode(node).content {
            Content::Text(text) => Ok(Some(text)),
            Content::Children(_) => Err(FeedError::NotText),
        }
    }
}

/// The XML as libxml decodes it: by a byte order mark, then by the declared encoding.
fn decode(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8(rest.to_vec()).ok();
    }
    if let Some((encoding, length)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling_and_without_replacement(&bytes[length..])
            .map(|text| text.into_owned());
    }

    let declared = declared_encoding(bytes);
    let Some(label) = declared.filter(|label| !label.eq_ignore_ascii_case("utf-8")) else {
        return String::from_utf8(bytes.to_vec()).ok();
    };
    let encoding = encoding_rs::Encoding::for_label(label.as_bytes())?;
    // The WHATWG labels map ISO-8859-1 to windows-1252; libxml decodes it as Latin-1.
    if encoding == encoding_rs::WINDOWS_1252 && !label.contains("1252") {
        return Some(bytes.iter().map(|&byte| char::from(byte)).collect());
    }

    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|text| text.into_owned())
}

/// The `encoding` of an XML declaration at the very start.
fn declared_encoding(bytes: &[u8]) -> Option<String> {
    let declaration = bytes.strip_prefix(b"<?xml")?;
    let declaration = &declaration[..declaration.windows(2).position(|pair| pair == b"?>")?];
    let declaration = std::str::from_utf8(declaration).ok()?;
    let after = &declaration[declaration.find("encoding")? + "encoding".len()..];
    let after = after.trim_start().strip_prefix('=')?.trim_start();
    let quote = after.chars().next().filter(|quote| matches!(quote, '"' | '\''))?;
    let value = &after[1..];

    Some(value[..value.find(quote)?].to_ascii_lowercase())
}

/// An element's name as written in the source, with its prefix (`DOMNode::$nodeName`).
fn qualified_name<'a>(node: Node<'a, '_>) -> &'a str {
    let source = &node.document().input_text()[node.range()];
    let source = source.strip_prefix('<').unwrap_or(source);

    source
        .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .next()
        .unwrap_or_default()
}

/// The elements xml-wrangler's reader yields for a dotted path such as `rss.channel.item`, in
/// document order. veewee's `nested` matcher looks for each name in turn along the element's
/// ancestry, starting after the previous match, and matches when the last name is the element.
fn reader_matches<'a, 'input>(
    document: &'a Document<'input>,
    names: &'a [&'a str],
) -> impl Iterator<Item = Node<'a, 'input>> + 'a {
    document.descendants().filter(move |node| {
        if !node.is_element() {
            return false;
        }
        let mut path: Vec<_> = node.ancestors().filter(Node::is_element).collect();
        path.reverse();

        let mut position = 0;
        for (index, name) in names.iter().enumerate() {
            match path[position..].iter().position(|step| qualified_name(*step) == *name) {
                Some(found) => position += found,
                None => return false,
            }
            if index == names.len() - 1 {
                return position == path.len() - 1;
            }
            position += 1;
        }

        false
    })
}

/// An element as xml-wrangler's `Element` holds it.
#[derive(Debug)]
struct Element {
    /// Its attributes without a namespace (the names poddle asks for).
    attributes: Vec<(String, String)>,
    content: Content,
}

#[derive(Debug)]
enum Content {
    /// The element's text, when it has no child elements.
    Text(String),
    /// Its child elements by name, in the order each name first appears. A name that repeats
    /// holds an element without attributes whose children are named `0`, `1` and so on.
    Children(Vec<(String, Element)>),
}

impl Element {
    /// veewee's `xml_decode` of the element, turned into elements as `XmlReader::parseXml` does.
    fn decode(node: Node<'_, '_>) -> Self {
        let attributes = node
            .attributes()
            .filter(|attribute| attribute.namespace().is_none())
            .map(|attribute| (attribute.name().to_owned(), attribute.value().to_owned()))
            .collect();

        let mut groups: Vec<(&str, Vec<Node<'_, '_>>)> = Vec::new();
        for child in node.children().filter(Node::is_element) {
            let name = qualified_name(child);
            match groups.iter_mut().find(|(group, _)| *group == name) {
                Some((_, nodes)) => nodes.push(child),
                None => groups.push((name, vec![child])),
            }
        }

        let content = if groups.is_empty() {
            Content::Text(
                node.children()
                    .filter(Node::is_text)
                    .filter_map(|text| text.text())
                    .collect(),
            )
        } else {
            Content::Children(
                groups
                    .into_iter()
                    .map(|(name, nodes)| {
                        let element = if let [single] = nodes[..] {
                            Self::decode(single)
                        } else {
                            Self {
                                attributes: Vec::new(),
                                content: Content::Children(
                                    nodes
                                        .into_iter()
                                        .enumerate()
                                        .map(|(index, node)| (index.to_string(), Self::decode(node)))
                                        .collect(),
                                ),
                            }
                        };
                        (name.to_owned(), element)
                    })
                    .collect(),
            )
        };

        Self { attributes, content }
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(attribute, _)| attribute == name)
            .map(|(_, value)| value.as_str())
    }

    /// `Arr::get($element->getContent(), $name)`: nothing when the content is text.
    fn child(&self, name: &str) -> Option<&Self> {
        match &self.content {
            Content::Children(children) => children
                .iter()
                .find(|(child, _)| child == name)
                .map(|(_, element)| element),
            Content::Text(_) => None,
        }
    }

    /// `getContent()` where PHP needs a string: an element with children is a `TypeError`.
    fn text(&self) -> Option<&str> {
        match &self.content {
            Content::Text(text) => Some(text),
            Content::Children(_) => None,
        }
    }

    fn text_is(&self, value: &str) -> bool {
        self.text() == Some(value)
    }
}

/// Poddle's XPath lookups under `/rss/channel`.
struct ChannelQuery<'a, 'input> {
    /// `None` when the XML doesn't parse, which makes every lookup empty.
    document: Option<&'a Document<'input>>,
}

impl<'a, 'input> ChannelQuery<'a, 'input> {
    /// Whether the element matches an XPath name test on the document without its default
    /// namespace: an unprefixed name matches unprefixed elements, a prefixed one the elements in the
    /// namespace `<rss>` declares for the prefix. `None` when `<rss>` doesn't declare it, which
    /// fails the query.
    fn name_test(&self, name: &'a str) -> Option<impl Fn(&Node<'_, '_>) -> bool + 'a> {
        let root = self.document?.root_element();
        let (namespace, local) = match name.split_once(':') {
            Some((prefix, local)) => (Some(root.lookup_namespace_uri(Some(prefix))?.to_owned()), local),
            None => (None, name),
        };

        Some(move |node: &Node<'_, '_>| {
            let prefixed = qualified_name(*node).contains(':');
            node.is_element()
                && node.tag_name().name() == local
                && match &namespace {
                    None => !prefixed,
                    Some(namespace) => prefixed && node.tag_name().namespace() == Some(namespace.as_str()),
                }
        })
    }

    /// The `/rss/channel` elements.
    fn channels(&self) -> Vec<Node<'a, 'input>> {
        let Some(document) = self.document else {
            return Vec::new();
        };
        let root = document.root_element();
        let is_rss = root.tag_name().name() == "rss" && !qualified_name(root).contains(':');
        if !is_rss {
            return Vec::new();
        }

        root.children()
            .filter(|child| child.is_element() && qualified_name(*child) == "channel")
            .collect()
    }

    /// The first `/rss/channel/<name>`.
    fn first(&self, name: &'a str) -> Option<Node<'a, 'input>> {
        let matches = self.name_test(name)?;

        self.channels()
            .into_iter()
            .flat_map(|channel| channel.children())
            .find(|child| matches(child))
    }

    /// `getSoleValue('<name>')`: the first match's text, if PHP finds it truthy.
    fn value(&self, name: &'a str) -> Option<String> {
        let text = Element::decode(self.first(name)?).text()?.to_owned();

        php::truthy(&text).then_some(text)
    }

    /// `getSoleValue('<name>@<attribute>')`.
    fn attribute(&self, name: &'a str, attribute: &str) -> Option<String> {
        let value = self.first(name)?.attribute(attribute)?.to_owned();

        php::truthy(&value).then_some(value)
    }

    /// `/rss/channel//<name>[not(ancestor::<name>)]`, decoded: such elements anywhere under the
    /// channel, items included, that aren't inside another one.
    fn elements(&self, name: &'a str) -> Vec<Element> {
        let Some(matches) = self.name_test(name) else {
            return Vec::new();
        };

        self.channels()
            .into_iter()
            .flat_map(|channel| channel.descendants().skip(1))
            .filter(|node| matches(node) && !node.ancestors().skip(1).any(|ancestor| matches(&ancestor)))
            .map(Element::decode)
            .collect()
    }
}

/// `Category::fromXmlElement`. Following Apple's guide, poddle keeps only the first subcategory.
fn category(element: Element) -> Result<Category, FeedError> {
    let text = element.attribute("text").ok_or(FeedError::InvalidCategory)?.to_owned();
    let sub_category = match element.child("itunes:category") {
        None => None,
        Some(sub) => {
            let text = match &sub.content {
                // `$content[0]`: the first of several subcategories; a single subcategory with
                // children of its own has no key 0, which Laravel turns into an exception.
                Content::Children(children) => match children.first() {
                    Some((key, first)) if key == "0" => first.attribute("text"),
                    _ => None,
                },
                // `$content[0]` of a string is a character, which has no `getAttribute`.
                Content::Text(text) if php::truthy(text) => None,
                Content::Text(_) => sub.attribute("text"),
            };

            Some(Box::new(Category {
                text: text.ok_or(FeedError::InvalidCategory)?.to_owned(),
                sub_category: None,
            }))
        }
    };

    Ok(Category { text, sub_category })
}

fn funding(element: Element) -> Result<Funding, FeedError> {
    Ok(Funding {
        url: element.attribute("url").ok_or(FeedError::InvalidFunding)?.to_owned(),
        text: element.text().ok_or(FeedError::InvalidFunding)?.to_owned(),
    })
}

fn txt(element: Element) -> Result<Txt, FeedError> {
    Ok(Txt {
        content: element.text().ok_or(FeedError::InvalidTxt)?.to_owned(),
        purpose: element.attribute("purpose").map(str::to_owned),
    })
}

/// `Episode::fromXmlElement`, or `None` where it throws.
fn episode(item: &Element) -> Option<Episode> {
    let title = item.child("title").or_else(|| item.child("itunes:title"))?;
    let guid = item.child("guid")?;
    let enclosure = item.child("enclosure")?;

    Some(Episode {
        title: title.text()?.to_owned(),
        guid: EpisodeGuid {
            value: guid.text()?.to_owned(),
            is_perma_link: guid.attribute("isPermaLink") == Some("true"),
        },
        enclosure: Enclosure {
            url: enclosure.attribute("url")?.to_owned(),
            kind: enclosure.attribute("type")?.to_owned(),
            length: enclosure.attribute("length").map_or(0, php::intval),
        },
        metadata: episode_metadata(item)?,
    })
}

/// `EpisodeMetadata::fromXmlElement`, or `None` where it throws.
fn episode_metadata(item: &Element) -> Option<EpisodeMetadata> {
    // A child read as `?string`: missing is null, an element with children a `TypeError`.
    let text = |name| match item.child(name) {
        None => Some(None),
        Some(element) => element.text().map(|text| Some(text.to_owned())),
    };
    // `optional($content, 'intval')`, where `intval` of an array is 1.
    let number = |name| item.child(name).map(|element| element.text().map_or(1, php::intval));

    Some(EpisodeMetadata {
        link: text("link")?,
        pub_date: match text("pubDate")? {
            None => None,
            Some(date) => parse_date(&date)?,
        },
        description: text("description")?,
        duration: match text("itunes:duration")? {
            None => None,
            Some(duration) => parse_duration_text(&duration)?,
        },
        image: item
            .child("itunes:image")
            .and_then(|image| image.attribute("href"))
            .map(str::to_owned),
        explicit: Some(
            item.child("itunes:explicit")
                .is_some_and(|explicit| explicit.text_is("true")),
        ),
        transcripts: transcripts(item.child("podcast:transcript"))?,
        episode: number("itunes:episode"),
        season: number("itunes:season"),
        kind: match text("itunes:episodeType")?.as_deref() {
            Some("full") => Some(EpisodeType::Full),
            Some("trailer") => Some(EpisodeType::Trailer),
            Some("bonus") => Some(EpisodeType::Bonus),
            _ => None,
        },
        block: Some(item.child("itunes:block").is_some_and(|block| block.text_is("yes"))),
    })
}

/// `getTranscripts`: one transcript, or each child of several (or of one with children).
fn transcripts(element: Option<&Element>) -> Option<Vec<Transcript>> {
    let Some(element) = element else {
        return Some(Vec::new());
    };
    let elements: Vec<&Element> = match &element.content {
        Content::Children(children) => children.iter().map(|(_, child)| child).collect(),
        Content::Text(_) => vec![element],
    };

    elements
        .into_iter()
        .map(|transcript| {
            Some(Transcript {
                url: transcript.attribute("url")?.to_owned(),
                kind: transcript.attribute("type")?.to_owned(),
                language: transcript.attribute("language").map(str::to_owned),
                rel: transcript.attribute("rel").map(str::to_owned),
            })
        })
        .collect()
}
