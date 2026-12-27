//! yEnc: how binaries are written into Usenet articles.

use memchr::memchr;

/// One decoded article.
pub struct Part {
    /// The file name in the article.
    pub name: String,
    /// Where the data belongs in the file (bytes from the start).
    pub offset: u64,
    pub data: Vec<u8>,
    /// False when the checksum in the article does not match the data.
    pub crc_ok: bool,
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let key = format!(" {key}=");
    let start = line.find(&key)? + key.len();
    line[start..].split(' ').next()
}

fn number(line: &str, key: &str) -> Option<u64> {
    field(line, key)?.trim().parse().ok()
}

/// Decodes the body of an article as the server sent it (lines ending in CRLF, dots at the start
/// of a line doubled).
pub fn decode(body: &[u8]) -> Result<Part, &'static str> {
    let mut rest = Some(body);
    let mut lines = std::iter::from_fn(|| {
        let text = rest?;
        let line = match memchr(b'\n', text) {
            Some(at) => {
                rest = Some(&text[at + 1..]);
                &text[..at]
            }
            None => {
                rest = None;
                text
            }
        };
        Some(line.strip_suffix(b"\r").unwrap_or(line))
    });
    let begin = lines
        .by_ref()
        .find(|line| line.starts_with(b"=ybegin "))
        .ok_or("not a yEnc article")?;
    let begin = String::from_utf8_lossy(begin);
    let name = begin
        .find(" name=")
        .map(|at| begin[at + 6..].trim().to_string())
        .unwrap_or_default();
    let mut offset = 0;
    let mut data = Vec::with_capacity(body.len());
    let mut end = None;
    let mut first = number(&begin, "part").is_some();
    for mut line in lines {
        if std::mem::take(&mut first) && line.starts_with(b"=ypart ") {
            let part = String::from_utf8_lossy(line);
            offset = number(&part, "begin")
                .ok_or("yEnc part without a start")?
                .saturating_sub(1);
            continue;
        }
        if line.starts_with(b"=yend") {
            end = Some(String::from_utf8_lossy(line).into_owned());
            break;
        }
        if line.starts_with(b"..") {
            line = &line[1..];
        }
        // Everything between two escapes at once; an escape is rare, about one in a hundred bytes.
        while let Some(at) = memchr(b'=', line) {
            data.extend(line[..at].iter().map(|byte| byte.wrapping_sub(42)));
            let Some(&escaped) = line.get(at + 1) else {
                line = &[];
                break;
            };
            data.push(escaped.wrapping_sub(106));
            line = &line[at + 2..];
        }
        data.extend(line.iter().map(|byte| byte.wrapping_sub(42)));
    }
    let end = end.ok_or("yEnc article is cut off")?;
    let expected = field(&end, "pcrc32")
        .or_else(|| field(&end, "crc32"))
        .and_then(|crc| u32::from_str_radix(crc.trim(), 16).ok());
    let size_ok = number(&end, "size").is_none_or(|size| size == data.len() as u64);
    let crc_ok = size_ok && expected.is_none_or(|crc| crc == crc32fast::hash(&data));
    Ok(Part {
        name,
        offset,
        data,
        crc_ok,
    })
}

/// The opposite of `decode`, for the tests and the example server: one article of a file.
pub fn encode(name: &str, part: u32, offset: u64, total: u64, data: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "=ybegin part={part} line=128 size={total} name={name}\r\n=ypart begin={} end={}\r\n",
        offset + 1,
        offset + data.len() as u64
    )
    .into_bytes();
    let mut column = 0;
    for &byte in data {
        let encoded = byte.wrapping_add(42);
        let critical =
            matches!(encoded, 0 | b'\n' | b'\r' | b'=') || (column == 0 && encoded == b'.');
        if critical {
            out.extend([b'=', encoded.wrapping_add(64)]);
            column += 2;
        } else {
            out.push(encoded);
            column += 1;
        }
        if column >= 128 {
            out.extend(b"\r\n");
            column = 0;
        }
    }
    if column > 0 {
        out.extend(b"\r\n");
    }
    out.extend(
        format!(
            "=yend size={} part={part} pcrc32={:08x}\r\n",
            data.len(),
            crc32fast::hash(data)
        )
        .bytes(),
    );
    out
}
