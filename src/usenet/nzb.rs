//! Reads an NZB file: the files of a post and the articles each one is made of.

use roxmltree::{Document, ParsingOptions};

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

pub fn parse(xml: &str) -> Result<Nzb, String> {
    let options = ParsingOptions {
        allow_dtd: true,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(xml, options).map_err(|error| error.to_string())?;
    let root = document.root_element();
    if root.tag_name().name() != "nzb" {
        return Err("not an NZB file".into());
    }
    let mut nzb = Nzb {
        files: Vec::new(),
        password: None,
    };
    for node in root.children().filter(|node| node.is_element()) {
        match node.tag_name().name() {
            "head" => {
                nzb.password = node
                    .children()
                    .find(|meta| meta.attribute("type") == Some("password"))
                    .and_then(|meta| meta.text())
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty());
            }
            "file" => {
                let mut segments: Vec<Segment> = node
                    .descendants()
                    .filter(|segment| segment.tag_name().name() == "segment")
                    .filter_map(|segment| {
                        let msgid = segment.text()?.trim();
                        let msgid = msgid.trim_start_matches('<').trim_end_matches('>');
                        // The id goes into an NNTP command as it is.
                        let fits = !msgid.is_empty()
                            && msgid.len() <= 250
                            && !msgid
                                .chars()
                                .any(|c| c.is_whitespace() || c.is_control() || "<>".contains(c));
                        fits.then(|| Segment {
                            number: segment
                                .attribute("number")
                                .and_then(|n| n.parse().ok())
                                .unwrap_or(0),
                            bytes: segment
                                .attribute("bytes")
                                .and_then(|n| n.parse().ok())
                                .unwrap_or(0),
                            msgid: msgid.to_string(),
                        })
                    })
                    .collect();
                segments.sort_by_key(|segment| segment.number);
                segments.dedup_by_key(|segment| segment.number);
                if !segments.is_empty() {
                    nzb.files.push(File {
                        subject: node.attribute("subject").unwrap_or_default().to_string(),
                        segments,
                    });
                }
            }
            _ => {}
        }
    }
    if nzb.files.is_empty() {
        return Err("the NZB lists no articles".into());
    }
    Ok(nzb)
}
