//! Just enough of the tar format to send a folder as one download, file after file.

const BLOCK: usize = 512;
/// What ends an archive.
pub const END: [u8; 2 * BLOCK] = [0; 2 * BLOCK];

fn octal(field: &mut [u8], value: u64) {
    let width = field.len() - 1;
    if value < 1 << (3 * width) {
        let text = format!("{value:0width$o}");
        field[..width].copy_from_slice(text.as_bytes());
    } else {
        // Too large for octal digits (files over 8 GiB): the binary form GNU tar introduced.
        let bytes = value.to_be_bytes();
        let at = field.len() - bytes.len();
        field[at..].copy_from_slice(&bytes);
        field[0] = 0x80;
    }
}

fn block(name: &[u8], size: u64, kind: u8, mtime: u64) -> [u8; BLOCK] {
    let mut header = [0u8; BLOCK];
    let length = name.len().min(100);
    header[..length].copy_from_slice(&name[..length]);
    octal(&mut header[100..108], 0o644);
    octal(&mut header[108..116], 0);
    octal(&mut header[116..124], 0);
    octal(&mut header[124..136], size);
    octal(&mut header[136..148], mtime);
    header[148..156].fill(b' ');
    header[156] = kind;
    header[257..265].copy_from_slice(b"ustar  \0");
    let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    header[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    header
}

/// Zero bytes after `size` bytes of content, up to the next block.
pub fn padding(size: u64) -> usize {
    (BLOCK - (size % BLOCK as u64) as usize) % BLOCK
}

/// What comes before a file's content. A name over 100 bytes gets a GNU long-name record first.
pub fn header(path: &str, size: u64, mtime: u64) -> Vec<u8> {
    let name = path.as_bytes();
    let mut out = Vec::with_capacity(3 * BLOCK);
    if name.len() > 100 {
        out.extend(block(b"././@LongLink", name.len() as u64 + 1, b'L', 0));
        out.extend(name);
        out.push(0);
        out.resize(out.len() + padding(name.len() as u64 + 1), 0);
    }
    out.extend(block(name, size, b'0', mtime));
    out
}
