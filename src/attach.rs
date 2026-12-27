//! Reading the files that are attached to a message.

use std::{
    fs::File,
    io::{Cursor, Read as _},
    path::Path,
    sync::Arc,
};

use anyhow::{Context as _, Result, bail};
use gpui_kit::{Image, ImageFormat};
use image::{DynamicImage, ImageDecoder as _, ImageReader};

const MAX_FILE_BYTES: u64 = 50_000_000;
/// More than most models can take in at once.
const MAX_TEXT_BYTES: usize = 1_000_000;
/// The longer side of an image, in pixels. Models shrink larger ones anyway.
const MAX_IMAGE_SIDE: u32 = 2048;
const JPEG_QUALITY: u8 = 90;

/// A file that has been read, ready to be sent with a message.
#[derive(Clone, Debug)]
pub struct Draft {
    pub name: String,
    pub body: Body,
}

#[derive(Clone, Debug)]
pub enum Body {
    /// Always a PNG or a JPEG, the right way up.
    Image(Arc<Image>),
    /// A text file, or the text of a PDF.
    Text(String),
}

impl Draft {
    pub fn is_image(&self) -> bool {
        matches!(self.body, Body::Image(_))
    }
}

/// Read a file by what is in it, whatever its name says. Slow for a long PDF
/// or a large image.
pub fn read(path: &Path) -> Result<Draft> {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    let body = read_body(path).with_context(|| format!("Can’t attach “{name}”"))?;
    Ok(Draft { name, body })
}

fn read_body(path: &Path) -> Result<Body> {
    let mut bytes = Vec::new();
    // One more than allowed, as a file can grow while it is read.
    File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!("it is larger than {} MB", MAX_FILE_BYTES / 1_000_000);
    }
    if is_heic(&bytes) {
        return read_image(&convert_heic(path)?);
    }
    if image::guess_format(&bytes).is_ok() {
        return read_image(&bytes);
    }
    // Some PDFs have a little junk before the header.
    let start = &bytes[..bytes.len().min(1024)];
    let text = if start.windows(5).any(|window| window == b"%PDF-") {
        read_pdf(&bytes)?
    } else {
        read_text(&bytes)?
    };
    if text.trim().is_empty() {
        bail!("it is empty");
    }
    if text.len() > MAX_TEXT_BYTES {
        bail!("it has more than {} MB of text", MAX_TEXT_BYTES / 1_000_000);
    }
    Ok(Body::Text(text))
}

fn read_image(bytes: &[u8]) -> Result<Body> {
    const PROBLEM: &str = "the image can’t be read";
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let is_photo = reader.format() == Some(image::ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder().context(PROBLEM)?;
    // Models don't look at the note a camera leaves about which way is up.
    let orientation = decoder.orientation().context(PROBLEM)?;
    let mut image = DynamicImage::from_decoder(decoder).context(PROBLEM)?;
    image.apply_orientation(orientation);
    if image.width().max(image.height()) > MAX_IMAGE_SIDE {
        image = image.resize(
            MAX_IMAGE_SIDE,
            MAX_IMAGE_SIDE,
            image::imageops::FilterType::Triangle,
        );
    }

    let mut encoded = Vec::new();
    let format = if is_photo {
        let encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, JPEG_QUALITY);
        image.to_rgb8().write_with_encoder(encoder)?;
        ImageFormat::Jpeg
    } else {
        let image = match image.color().has_alpha() {
            true => DynamicImage::ImageRgba8(image.into_rgba8()),
            false => DynamicImage::ImageRgb8(image.into_rgb8()),
        };
        image.write_to(&mut Cursor::new(&mut encoded), image::ImageFormat::Png)?;
        ImageFormat::Png
    };
    Ok(Body::Image(Arc::new(Image::from_bytes(format, encoded))))
}

/// Whether it is a photo as iPhones take them.
fn is_heic(bytes: &[u8]) -> bool {
    bytes.get(4..12).is_some_and(|kind| {
        [b"ftypheic", b"ftypheix", b"ftypmif1", b"ftypmsf1"]
            .iter()
            .any(|heic| kind == *heic)
    })
}

/// Turn a HEIC photo into a JPEG with the converter that comes with macOS.
fn convert_heic(path: &Path) -> Result<Vec<u8>> {
    if !cfg!(target_os = "macos") {
        bail!("HEIC images can’t be read here. Save it as a JPEG first");
    }
    let name = format!("chat-{}.jpg", jiff::Timestamp::now().as_nanosecond());
    let target = std::env::temp_dir().join(name);
    let output = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg"])
        .arg(std::path::absolute(path)?)
        .arg("--out")
        .arg(&target)
        .output()?;
    let bytes = std::fs::read(&target);
    std::fs::remove_file(&target).ok();
    match bytes {
        Ok(bytes) if output.status.success() => Ok(bytes),
        _ => bail!("the image can’t be read"),
    }
}

fn read_pdf(bytes: &[u8]) -> Result<String> {
    // The parser panics on some of the odder files.
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes));
    let text = match text {
        Ok(Ok(text)) => tidy(&text),
        Ok(Err(err)) => {
            eprintln!("could not read a PDF: {err}");
            bail!("the PDF is damaged or needs a password");
        }
        Err(_) => bail!("the PDF can’t be read"),
    };
    if text.is_empty() {
        bail!("the PDF has no text in it. Scanned pages can be attached as images");
    }
    Ok(text)
}

/// Drop the padding that stands for a PDF's layout, which only takes up a
/// model's context.
fn tidy(text: &str) -> String {
    let mut tidied = String::new();
    let mut is_after_gap = false;
    for line in text.lines() {
        let mut words = line.split_whitespace().peekable();
        if words.peek().is_none() {
            is_after_gap = !tidied.is_empty();
            continue;
        }
        if std::mem::take(&mut is_after_gap) {
            tidied.push('\n');
        }
        for (ix, word) in words.enumerate() {
            if ix > 0 {
                tidied.push(' ');
            }
            tidied.push_str(word);
        }
        tidied.push('\n');
    }
    tidied
}

fn read_text(bytes: &[u8]) -> Result<String> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => return Ok(utf16(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => return Ok(utf16(rest, u16::from_be_bytes)),
        _ => {}
    }
    if bytes.contains(&0) {
        bail!("it isn’t an image, a PDF or a text file");
    }
    // Text in an old encoding loses its accents, but can still be read.
    let text = String::from_utf8_lossy(bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;

    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn text(path: &Path) -> String {
        match read(path).unwrap().body {
            Body::Text(text) => text,
            Body::Image(_) => panic!("not text"),
        }
    }

    fn error(path: &Path) -> String {
        format!("{:#}", read(path).unwrap_err())
    }

    /// A PDF of one page that says `line`.
    pub fn pdf(line: &str) -> Vec<u8> {
        let page = format!("BT /F1 12 Tf 72 720 Td ({line}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_string(),
        ];
        let mut file = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (ix, object) in objects.iter().enumerate() {
            offsets.push(file.len());
            file.push_str(&format!("{} 0 obj\n{object}\nendobj\n", ix + 1));
        }
        let table = file.len();
        file.push_str("xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            file.push_str(&format!("{offset:010} 00000 n \n"));
        }
        file.push_str(&format!(
            "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n"
        ));
        file.into_bytes()
    }

    #[test]
    fn reads_text_in_common_encodings() {
        let temp = tempfile::tempdir().unwrap();
        let utf16: Vec<u8> = [0xfeff_u16]
            .into_iter()
            .chain("héllo".encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        for (name, bytes) in [
            ("a.rs", "héllo".as_bytes()),
            ("bom.txt", "\u{feff}héllo".as_bytes()),
            ("utf16.csv", &utf16),
        ] {
            assert_eq!(text(&write(temp.path(), name, bytes)), "héllo", "{name}");
        }
        let latin = write(temp.path(), "latin.txt", b"h\xe9llo");
        assert_eq!(text(&latin), "h\u{fffd}llo");
    }

    #[test]
    fn reads_the_text_of_a_pdf() {
        let temp = tempfile::tempdir().unwrap();
        // By its content, not its name.
        let path = write(temp.path(), "plan", &pdf("Revenue was   42 crowns"));
        assert_eq!(text(&path).trim(), "Revenue was 42 crowns");
        assert_eq!(read(&path).unwrap().name, "plan");

        let blank = write(temp.path(), "scan.pdf", &pdf(""));
        assert!(error(&blank).contains("no text in it"), "{}", error(&blank));
        let broken = write(temp.path(), "broken.pdf", b"%PDF-1.4\nnope");
        assert!(error(&broken).starts_with("Can’t attach “broken.pdf”"));
    }

    #[test]
    fn tidies_padding() {
        assert_eq!(tidy("\n\n a   b \n  \n\n\nc\nd  "), "a b\n\nc\nd\n");
        assert_eq!(tidy(" \n "), "");
    }

    #[test]
    fn shrinks_and_converts_images() {
        let temp = tempfile::tempdir().unwrap();
        for (name, expected) in [
            ("a.png", ImageFormat::Png),
            ("a.jpg", ImageFormat::Jpeg),
            ("a.webp", ImageFormat::Png),
            ("a.gif", ImageFormat::Png),
        ] {
            let path = temp.path().join(name);
            image::RgbImage::new(3000, 1500).save(&path).unwrap();
            let Body::Image(image) = read(&path).unwrap().body else {
                panic!("{name} is not an image");
            };
            assert_eq!(image.format, expected, "{name}");
            let image = image::load_from_memory(&image.bytes).unwrap();
            assert_eq!((image.width(), image.height()), (2048, 1024), "{name}");
        }
    }

    #[test]
    fn turns_photos_the_right_way_up() {
        let temp = tempfile::tempdir().unwrap();
        let mut photo = Vec::new();
        image::RgbImage::new(40, 20)
            .write_to(&mut Cursor::new(&mut photo), image::ImageFormat::Jpeg)
            .unwrap();
        // Right after the start marker, a note that it was taken sideways.
        let mut exif = b"\xff\xe1\x00\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
        exif.extend(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
        photo.splice(2..2, exif);
        let path = write(temp.path(), "photo.jpg", &photo);
        let Body::Image(image) = read(&path).unwrap().body else {
            panic!("not an image");
        };
        let image = image::load_from_memory(&image.bytes).unwrap();
        assert_eq!((image.width(), image.height()), (20, 40));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_heic_photos() {
        let temp = tempfile::tempdir().unwrap();
        let (png, heic) = (temp.path().join("a.png"), temp.path().join("a.heic"));
        image::RgbImage::new(64, 32).save(&png).unwrap();
        let made = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "heic"])
            .arg(&png)
            .arg("--out")
            .arg(&heic)
            .output()
            .unwrap();
        if !made.status.success() || !heic.exists() {
            eprintln!("skipped: this Mac can't write HEIC");
            return;
        }
        assert!(read(&heic).unwrap().is_image());
    }

    #[test]
    fn turns_down_what_it_cannot_read() {
        let temp = tempfile::tempdir().unwrap();
        for (name, bytes, reason) in [
            ("a.zip", &b"PK\x03\x04\0\0"[..], "isn’t an image"),
            ("empty.txt", b" \n", "it is empty"),
            ("bad.png", b"\x89PNG\r\n\x1a\nnope", "can’t be read"),
        ] {
            let error = error(&write(temp.path(), name, bytes));
            assert!(error.contains(reason) && error.contains(name), "{error}");
        }
        let long = "a".repeat(MAX_TEXT_BYTES + 1);
        let long = write(temp.path(), "long.txt", long.as_bytes());
        assert!(error(&long).contains("more than 1 MB of text"));
        assert!(read(&temp.path().join("gone.txt")).is_err());
        assert!(read(temp.path()).is_err());
    }
}
