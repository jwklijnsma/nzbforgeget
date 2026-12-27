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

#[test]
fn an_nzb_is_read_however_it_is_written() {
    let read = |body: &str| {
        nzb::parse(&format!(
            "<?xml version=\"1.0\" encoding=\"iso-8859-1\"?>\n<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\" \
             \"http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd\">\n<!-- made by a robot --><nzb>{body}</nzb>"
        ))
    };
    let parsed = read(
        "<head><meta type=\"title\">T</meta><meta type=\"password\"> a&amp;b&#33; </meta></head>\
         <file subject=\"&quot;a &amp; b.rar&quot; yEnc (1/3)\"><groups><group>alt.test</group></groups><segments>\
         <segment number=\"3\" bytes=\"30\"><![CDATA[three@x]]></segment>\
         <segment number=\"1\" bytes=\"10\">&lt;one@x&gt;</segment><!-- gone -->\
         <segment number=\"1\" bytes=\"10\">again@x</segment><segment number=\"4\" bytes=\"1\"/>\
         <segment bytes=\"20\" number=\"2\">\n two&#64;x\n</segment></segments></file>\
         <file subject=\"nothing\"><segments/></file>",
    )
    .unwrap();
    assert_eq!(parsed.password.as_deref(), Some("a&b!"));
    assert_eq!(parsed.files.len(), 1);
    assert_eq!(parsed.files[0].name(), "a & b.rar");
    let ids: Vec<&str> = parsed.files[0]
        .segments
        .iter()
        .map(|segment| segment.msgid.as_str())
        .collect();
    assert_eq!(ids, ["one@x", "two@x", "three@x"]);
    assert_eq!(parsed.bytes(), 60);

    // With a namespace prefix.
    let prefixed = "<n:nzb xmlns:n=\"x\"><n:file subject=\"s\"><n:segments><n:segment number=\"1\">a@b\
                    </n:segment></n:segments></n:file></n:nzb>";
    assert_eq!(nzb::parse(prefixed).unwrap().files.len(), 1);

    let file =
        "<file subject=\"s\"><segments><segment number=\"1\">a@b</segment></segments></file>";
    assert!(read(file).is_ok());
    // Cut off while it was sent, tags that don't match, an entity nobody knows, not XML, nothing.
    assert!(nzb::parse(&format!("<nzb>{file}")).is_err());
    assert!(nzb::parse(&format!("<nzb>{file}<file></nzb>")).is_err());
    assert!(
        read(
            "<file subject=\"s\"><segments><segment number=\"1\">&what;</segment></segments></file>"
        )
        .is_err()
    );
    assert!(nzb::parse("not xml").is_err());
    assert!(nzb::parse("").is_err());
}

#[test]
fn an_nzb_on_disk_reads_the_same() {
    let data = content(5000);
    let (text, _) = post(&[Posted {
        name: "a.bin",
        data: &data,
        article: 100,
    }]);
    let path = support::temp_dir().join("a.nzb");
    std::fs::write(&path, &text).unwrap();
    let (disk, memory) = (nzb::open(&path).unwrap(), nzb::parse(&text).unwrap());
    let ids = |nzb: &nzb::Nzb| -> Vec<String> {
        nzb.files[0]
            .segments
            .iter()
            .map(|s| s.msgid.clone())
            .collect()
    };
    assert_eq!(ids(&disk).len(), 50);
    assert_eq!(ids(&disk), ids(&memory));
    assert!(nzb::open(&path.with_extension("gone")).is_err());
}

#[test]
fn low_memory_lowers_what_is_not_set() {
    use app::settings::{Settings, low_memory, memory_limit};
    let settings = |set: &[(&str, &str)]| {
        Settings::read(&|name| {
            let found = set.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        })
    };
    let normal = settings(&[("LOW_MEMORY", "0")]);
    assert_eq!((normal.connections, normal.par2_memory), (16, 0));
    let low = settings(&[("LOW_MEMORY", "1")]);
    assert_eq!((low.connections, low.par2_memory), (4, 32));
    // What is set wins.
    let own = settings(&[("LOW_MEMORY", "1"), ("NNTP_CONNECTIONS", "10")]);
    assert_eq!((own.connections, own.par2_memory), (10, 32));
    assert!(low_memory(Some("yes")) && !low_memory(Some("off")));

    let meminfo = "MemTotal:        2048000 kB\nMemFree:          100000 kB\n";
    assert_eq!(memory_limit(meminfo, "max\n"), Some(2_048_000 * 1024));
    assert_eq!(memory_limit(meminfo, "268435456\n"), Some(268_435_456));
    assert_eq!(memory_limit("", ""), None);
}
