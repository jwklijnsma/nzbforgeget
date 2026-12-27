//! Reads an NZB file: the files of a post and the articles each one is made of.

use std::io::{BufRead, BufReader};
use std::path::Path;

use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

pub struct Segment {
    pub number: u32,
    /// Size of the article as posted (encoded), as the NZB states it.
    pub bytes: u64,
    pub msgid: String,
}

pub struct File {
    pub subject: String,
    pub segments: Vec<Segment>,
}

pub struct Nzb {
    pub files: Vec<File>,
    pub password: Option<String>,
}

impl File {
    pub fn bytes(&self) -> u64 {
        self.segments.iter().map(|segment| segment.bytes).sum()
    }

    /// The file name in the subject: the text between quotes, or else the first word with a dot.
    /// The name in the article itself (yEnc) wins once it is known.
    pub fn name(&self) -> String {
        let quoted = self
            .subject
            .split('"')
            .nth(1)
            .filter(|name| !name.is_empty());
        let word = || {
            self.subject
                .split_whitespace()
                .find(|word| word.contains('.') && !word.starts_with('('))
        };
        quoted.or_else(word).unwrap_or(&self.subject).to_string()
    }
}

impl Nzb {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(File::bytes).sum()
    }
}

/// A `.par2` file with recovery blocks (`name.vol003+04.par2`), only needed for a repair.
pub fn is_par2_volume(name: &str) -> bool {
    let lower = name.to_lowercase();
    let Some(stem) = lower.strip_suffix(".par2") else {
        return false;
    };
    stem.rsplit_once(".vol").is_some_and(|(_, blocks)| {
        blocks.contains('+') && blocks.chars().all(|c| c.is_ascii_digit() || c == '+')
    })
}

pub fn is_par2(name: &str) -> bool {
    name.to_lowercase().ends_with(".par2")
}

/// The article id of a segment, when it can go into an NNTP command as it is.
fn article_id(text: &str) -> Option<String> {
    let id = text.trim().trim_start_matches('<').trim_end_matches('>');
    let fits = !id.is_empty()
        && id.len() <= 250
        && !id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "<>".contains(c));
    fits.then(|| id.to_string())
}

fn attribute(tag: &BytesStart<'_>, name: &str) -> Option<String> {
    let found = tag.try_get_attribute(name).ok()??;
    Some(
        found
            .normalized_value(XmlVersion::Explicit1_0)
            .ok()?
            .into_owned(),
    )
}

fn number<T: std::str::FromStr + Default>(tag: &BytesStart<'_>, name: &str) -> T {
    attribute(tag, name)
        .and_then(|value| value.parse().ok())
        .unwrap_or_default()
}

pub fn parse(xml: &str) -> Result<Nzb, String> {
    read(xml.as_bytes())
}

/// The NZB in a file, without having the text in memory.
pub fn open(path: &Path) -> Result<Nzb, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    read(BufReader::with_capacity(1 << 16, file))
}

/// Reads the elements one after another. The NZB of a large post has a hundred thousand articles:
/// as a tree they would take ten times the memory of the list this gives.
fn read(source: impl BufRead) -> Result<Nzb, String> {
    let mut reader = Reader::from_reader(source);
    let config = reader.config_mut();
    config.expand_empty_elements = true;
    let mut buffer = Vec::new();
    let mut nzb = Nzb {
        files: Vec::new(),
        password: None,
    };
    // The names of the elements around the place that is being read, the root first.
    let mut path: Vec<String> = Vec::new();
    let mut root = false;
    let mut file: Option<File> = None;
    let mut segment: Option<Segment> = None;
    let mut password = false;
    let mut text = String::new();
    loop {
        buffer.clear();
        match reader
            .read_event_into(&mut buffer)
            .map_err(|error| error.to_string())?
        {
            Event::Start(tag) => {
                let name = tag.local_name().as_ref().to_string();
                match (path.len(), name.as_str()) {
                    (0, "nzb") if !root => root = true,
                    (0, _) => return Err("not an NZB file".into()),
                    (1, "file") => {
                        file = Some(File {
                            subject: attribute(&tag, "subject").unwrap_or_default(),
                            segments: Vec::new(),
                        });
                    }
                    (2, "meta") if path[1] == "head" => {
                        password = nzb.password.is_none()
                            && attribute(&tag, "type").as_deref() == Some("password");
                        text.clear();
                    }
                    (_, "segment") if file.is_some() => {
                        segment = Some(Segment {
                            number: number(&tag, "number"),
                            bytes: number(&tag, "bytes"),
                            msgid: String::new(),
                        });
                        text.clear();
                    }
                    _ => {}
                }
                path.push(name);
            }
            Event::End(_) => {
                let name = path.pop().unwrap_or_default();
                match name.as_str() {
                    "segment" => {
                        if let (Some(mut segment), Some(file)) = (segment.take(), file.as_mut())
                            && let Some(msgid) = article_id(&text)
                        {
                            segment.msgid = msgid;
                            file.segments.push(segment);
                        }
                    }
                    "meta" if std::mem::take(&mut password) => {
                        nzb.password = Some(text.trim().to_string()).filter(|p| !p.is_empty());
                    }
                    "file" if path.len() == 1 => {
                        if let Some(mut file) = file.take() {
                            file.segments.sort_by_key(|segment| segment.number);
                            file.segments.dedup_by_key(|segment| segment.number);
                            file.segments.shrink_to_fit();
                            if !file.segments.is_empty() {
                                nzb.files.push(file);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(part) if segment.is_some() || password => text.push_str(&part),
            Event::CData(part) if segment.is_some() || password => text.push_str(&part),
            // `&lt;`, `&#64;`: a character that is written another way.
            Event::GeneralRef(part) if segment.is_some() || password => {
                if let Ok(Some(character)) = part.resolve_char_ref() {
                    text.push(character);
                } else if let Some(known) = resolve_predefined_entity(&part) {
                    text.push_str(known);
                } else {
                    return Err(format!("unknown entity {}", &*part));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !root {
        return Err("not an NZB file".into());
    }
    if !path.is_empty() {
        return Err("the file is cut off".into());
    }
    if nzb.files.is_empty() {
        return Err("the NZB lists no articles".into());
    }
    Ok(nzb)
}
