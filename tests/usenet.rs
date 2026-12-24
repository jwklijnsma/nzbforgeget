//! The file formats: NZB, yEnc and tar.

mod support;

use app::settings::safe_name;
use app::tar;
use app::usenet::{nzb, yenc};
use support::{Posted, content, post};

#[test]
fn yenc_round_trip_keeps_every_byte() {
    let data = content(100_000);
    let article = yenc::encode("a file.bin", 3, 4096, 500_000, &data);
    let part = yenc::decode(&article).unwrap();
    assert_eq!(part.name, "a file.bin");
    assert_eq!(part.offset, 4096);
    assert!(part.crc_ok);
    assert_eq!(part.data, data);
}

#[test]
fn yenc_notices_damage_and_removes_dot_stuffing() {
    let data = content(1000);
    let mut article = yenc::encode("x.bin", 1, 0, 1000, &data);
    let at = article.windows(2).position(|pair| pair == b"\r\n").unwrap() + 40;
    article[at + 60] ^= 1;
    assert!(!yenc::decode(&article).unwrap().crc_ok);
    assert!(yenc::decode(b"plain text\r\n").is_err());

    // A server doubles a dot at the start of a line; "X" is the dot's encoded partner here.
    let stuffed = b"=ybegin line=128 size=2 name=d\r\n..X\r\n=yend size=2\r\n";
    assert_eq!(
        yenc::decode(stuffed).unwrap().data,
        [b'.'.wrapping_sub(42), b'X'.wrapping_sub(42)]
    );
}

#[test]
fn an_nzb_gives_files_segments_and_password() {
    let data = content(3000);
    let (text, articles) = post(&[
        Posted {
            name: "movie.mkv",
            data: &data,
            article: 1000,
        },
        Posted {
            name: "movie.vol00+01.par2",
            data: &data[..10],
            article: 1000,
        },
    ]);
    let text = text.replace(
        "<file ",
        "<head><meta type=\"password\">secret</meta></head><file ",
    );
    let parsed = nzb::parse(&text).unwrap();
    assert_eq!(parsed.password.as_deref(), Some("secret"));
    assert_eq!(parsed.files.len(), 2);
    assert_eq!(parsed.files[0].name(), "movie.mkv");
    assert_eq!(parsed.files[0].segments.len(), 3);
    assert_eq!(parsed.files[0].segments[2].msgid, "movie.mkv.3@test");
    assert_eq!(
        parsed.bytes(),
        articles.values().map(|body| body.len() as u64).sum::<u64>()
    );
    assert!(nzb::is_par2_volume(&parsed.files[1].name()));
    assert!(!nzb::is_par2_volume("movie.par2") && nzb::is_par2("Movie.PAR2"));

    assert!(nzb::parse("<html></html>").is_err());
    assert!(nzb::parse("<nzb></nzb>").is_err());
    // An id that would start a second NNTP command is dropped.
    let evil = "<nzb><file subject=\"x\"><segments><segment number=\"1\">a@b\r\nQUIT</segment></segments></file></nzb>";
    assert!(nzb::parse(evil).is_err());
}

#[test]
fn names_from_outside_stay_inside_their_folder() {
    assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
    assert_eq!(safe_name(".."), "unnamed");
    assert_eq!(safe_name(" .hidden "), "hidden");
    assert_eq!(safe_name("Some.Movie.2024"), "Some.Movie.2024");
    assert!(safe_name(&"x".repeat(500)).len() <= 200);
}

#[test]
fn tar_headers_are_valid() {
    let header = tar::header("dir/file.bin", 1234, 0);
    assert_eq!(header.len(), 512);
    assert_eq!(&header[..12], b"dir/file.bin");
    assert_eq!(&header[124..135], b"00000002322");
    let sum: u32 = header
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u32::from(b)
            }
        })
        .sum();
    assert_eq!(
        std::str::from_utf8(&header[148..154]).unwrap(),
        format!("{sum:06o}")
    );
    assert_eq!(tar::padding(1234), 512 - 1234 % 512);
    assert_eq!(tar::padding(1024), 0);

    let long = format!("{}/file.bin", "d".repeat(150));
    let header = tar::header(&long, 9 << 30, 0);
    assert_eq!(header.len(), 512 * 3);
    assert_eq!(&header[..13], b"././@LongLink");
    assert_eq!(&header[512..512 + long.len()], long.as_bytes());
    // Over 8 GiB: the size is binary.
    assert_eq!(header[1024 + 124], 0x80);
}
