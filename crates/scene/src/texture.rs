use image::ImageFormat;

use crate::Error;
use crate::reader::Reader;

const RAW: i32 = -1;
const JPEG: i32 = 2;
const PNG: i32 = 13;

const POINT_SAMPLED: u32 = 1;
const CLAMPED: u32 = 2;
const ANIMATED: u32 = 4;
const VIDEO: u32 = 32;

const MAX_SIDE: u32 = 32_768;
const MAX_IMAGES: usize = 1024;
const MAX_MIPS: usize = 32;
const MAX_FRAMES: usize = 65_536;
const MAX_BYTES: usize = 1 << 29;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Rgba8,
    Rg8,
    R8,
    Bc1,
    Bc2,
    Bc3,
    Bc7,
}

impl Format {
    fn from_code(code: i32) -> Result<Self, Error> {
        return match code {
            0 => Ok(Self::Rgba8),
            4 => Ok(Self::Bc3),
            6 => Ok(Self::Bc2),
            7 => Ok(Self::Bc1),
            8 => Ok(Self::Rg8),
            9 => Ok(Self::R8),
            12 => Ok(Self::Bc7),
            other => Err(Error::Unsupported(format!("texture format {other}"))),
        };
    }

    pub fn code(self) -> i64 {
        return match self {
            Self::Rgba8 => 0,
            Self::Bc3 => 4,
            Self::Bc2 => 6,
            Self::Bc1 => 7,
            Self::Rg8 => 8,
            Self::R8 => 9,
            Self::Bc7 => 12,
        };
    }

    pub fn block(self) -> u32 {
        return if matches!(self, Self::Rgba8 | Self::Rg8 | Self::R8) { 1 } else { 4 };
    }

    pub fn gpu(self) -> wgpu::TextureFormat {
        return match self {
            Self::Rgba8 => wgpu::TextureFormat::Rgba8Unorm,
            Self::Rg8 => wgpu::TextureFormat::Rg8Unorm,
            Self::R8 => wgpu::TextureFormat::R8Unorm,
            Self::Bc1 => wgpu::TextureFormat::Bc1RgbaUnorm,
            Self::Bc2 => wgpu::TextureFormat::Bc2RgbaUnorm,
            Self::Bc3 => wgpu::TextureFormat::Bc3RgbaUnorm,
            Self::Bc7 => wgpu::TextureFormat::Bc7RgbaUnorm,
        };
    }

    pub fn byte_length(self, width: u32, height: u32) -> usize {
        let (width, height) = (width as usize, height as usize);
        let blocks = width.div_ceil(4) * height.div_ceil(4);
        return match self {
            Self::Rgba8 => width * height * 4,
            Self::Rg8 => width * height * 2,
            Self::R8 => width * height,
            Self::Bc1 => blocks * 8,
            Self::Bc2 | Self::Bc3 | Self::Bc7 => blocks * 16,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub image: usize,
    pub seconds: f32,
    pub origin: [f32; 2],
    pub x_axis: [f32; 2],
    pub y_axis: [f32; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Texture {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub content_width: u32,
    pub content_height: u32,
    pub smooth: bool,
    pub clamped: bool,
    pub mipped: bool,
    pub images: Vec<Vec<Mip>>,
    pub frames: Vec<Frame>,
    pub video: Option<Vec<u8>>,
}

impl Texture {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(bytes);
        if !reader.tag()?.starts_with("TEXV") || !reader.tag()?.starts_with("TEXI") {
            return Err(Error::Format("not a Wallpaper Engine texture"));
        }
        let format = Format::from_code(reader.i32()?)?;
        let flags = reader.u32()?;
        let (width, height) = (side(&mut reader)?, side(&mut reader)?);
        let (content_width, content_height) = (side(&mut reader)?, side(&mut reader)?);
        reader.u32()?;
        let version = section(reader.tag()?, "TEXB")?;
        let count = reader.count(MAX_IMAGES)?;
        let codec = if version >= 3 { reader.i32()? } else { RAW };
        let film = version >= 4 && reader.u32()? == 1;
        let mut images = Vec::new();
        let mut mipped = false;
        let mut video = None;
        if film || flags & VIDEO != 0 {
            video = Some(read_video(&mut reader, version)?);
        } else {
            for _ in 0..count {
                let (mips, listed) = read_mips(&mut reader, version, format, codec)?;
                mipped |= listed > 1;
                images.push(mips);
            }
        }
        let animated = flags & ANIMATED != 0 && video.is_none();
        let frames = if animated { read_frames(&mut reader)? } else { Vec::new() };
        return Ok(Self {
            format: if codec == RAW { format } else { Format::Rgba8 },
            width,
            height,
            content_width,
            content_height,
            smooth: flags & POINT_SAMPLED == 0,
            clamped: flags & CLAMPED != 0,
            mipped,
            images,
            frames,
            video,
        });
    }
}

fn section(tag: &str, name: &str) -> Result<u32, Error> {
    let number = tag.strip_prefix(name).and_then(|number| number.parse().ok());
    return number.ok_or(Error::Format("unexpected texture section"));
}

fn side(reader: &mut Reader<'_>) -> Result<u32, Error> {
    let side = reader.u32()?;
    if side > MAX_SIDE {
        return Err(Error::Format("the texture is too large"));
    }
    return Ok(side);
}

fn read_mips(reader: &mut Reader<'_>, version: u32, format: Format, codec: i32) -> Result<(Vec<Mip>, usize), Error> {
    let count = reader.count(MAX_MIPS)?;
    let mut mips = Vec::with_capacity(count);
    for level in 0..count {
        let (width, height) = (side(reader)?, side(reader)?);
        let (packed, unpacked) = if version >= 2 { (reader.u32()? == 1, reader.size()?) } else { (false, 0) };
        let length = reader.size()?;
        let stored = reader.take(length)?;
        if codec != RAW && level > 0 {
            continue;
        }
        let mut data = if packed { unpack(stored, unpacked)? } else { stored.to_vec() };
        if codec != RAW {
            mips.push(decode(&data, codec)?);
            continue;
        }
        let expected = format.byte_length(width, height);
        if data.len() < expected {
            return Err(Error::Truncated);
        }
        data.truncate(expected);
        mips.push(Mip { width, height, data });
    }
    return Ok((mips, count));
}

fn read_video(reader: &mut Reader<'_>, version: u32) -> Result<Vec<u8>, Error> {
    reader.count(MAX_MIPS)?;
    reader.take(if version >= 2 { 16 } else { 8 })?;
    let length = reader.size()?;
    return Ok(reader.take(length)?.to_vec());
}

fn unpack(stored: &[u8], size: usize) -> Result<Vec<u8>, Error> {
    if size > MAX_BYTES {
        return Err(Error::Format("the texture is too large"));
    }
    return lz4_flex::block::decompress(stored, size).map_err(|_| Error::Format("damaged texture data"));
}

fn decode(data: &[u8], codec: i32) -> Result<Mip, Error> {
    let format = match codec {
        JPEG => ImageFormat::Jpeg,
        PNG => ImageFormat::Png,
        other => return Err(Error::Unsupported(format!("texture image codec {other}"))),
    };
    let picture = image::load_from_memory_with_format(data, format)?.into_rgba8();
    let (width, height) = picture.dimensions();
    return Ok(Mip { width, height, data: picture.into_raw() });
}

fn read_frames(reader: &mut Reader<'_>) -> Result<Vec<Frame>, Error> {
    let version = section(reader.tag()?, "TEXS")?;
    let count = reader.count(MAX_FRAMES)?;
    if version >= 3 {
        reader.take(8)?;
    }
    let mut frames = Vec::new();
    for _ in 0..count {
        let image = reader.size()?;
        let seconds = reader.f32()?;
        let mut pair = || Ok::<_, Error>([coordinate(reader, version)?, coordinate(reader, version)?]);
        frames.push(Frame { image, seconds, origin: pair()?, x_axis: pair()?, y_axis: pair()? });
    }
    return Ok(frames);
}

#[allow(clippy::cast_precision_loss)]
fn coordinate(reader: &mut Reader<'_>, version: u32) -> Result<f32, Error> {
    return if version >= 2 { reader.f32() } else { reader.i32().map(|value| value as f32) };
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[derive(Default)]
    struct Builder(Vec<u8>);

    impl Builder {
        fn tag(mut self, tag: &str) -> Self {
            self.0.extend_from_slice(tag.as_bytes());
            self.0.push(0);
            return self;
        }

        fn ints(mut self, values: &[i32]) -> Self {
            for value in values {
                self.0.extend_from_slice(&value.to_le_bytes());
            }
            return self;
        }

        fn floats(mut self, values: &[f32]) -> Self {
            for value in values {
                self.0.extend_from_slice(&value.to_le_bytes());
            }
            return self;
        }

        fn bytes(mut self, bytes: &[u8]) -> Self {
            self.0.extend_from_slice(bytes);
            return self;
        }
    }

    fn header(format: i32, flags: i32) -> Builder {
        return Builder::default().tag("TEXV0005").tag("TEXI0001").ints(&[format, flags, 2, 2, 2, 1, 0]);
    }

    fn length(bytes: &[u8]) -> i32 {
        return i32::try_from(bytes.len()).expect("length");
    }

    #[test]
    fn packed_pixels_are_restored() {
        let pixels: Vec<u8> = (0..16).collect();
        let packed = lz4_flex::block::compress(&pixels);
        let file = header(0, 2).tag("TEXB0003").ints(&[1, RAW, 1, 2, 2, 1, 16, length(&packed)]).bytes(&packed);
        let texture = Texture::parse(&file.0).expect("texture");
        assert_eq!(texture.format, Format::Rgba8);
        assert_eq!((texture.width, texture.height), (2, 2));
        assert_eq!((texture.content_width, texture.content_height), (2, 1));
        assert!(texture.clamped && texture.smooth);
        assert_eq!(texture.images, vec![vec![Mip { width: 2, height: 2, data: pixels }]]);
    }

    #[test]
    fn the_oldest_layout_has_no_compression_fields() {
        let file = header(9, 1).tag("TEXB0001").ints(&[1, 1, 2, 2, 4]).bytes(&[1, 2, 3, 4]);
        let texture = Texture::parse(&file.0).expect("texture");
        assert_eq!(texture.format, Format::R8);
        assert!(!texture.smooth && !texture.clamped);
        assert_eq!(texture.images[0][0].data, [1, 2, 3, 4]);
    }

    #[test]
    fn stored_pictures_are_decoded_to_pixels() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(2, 1, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .expect("png");
        let file = header(0, 0).tag("TEXB0004").ints(&[1, PNG, 0, 1, 2, 1, 0, 0, length(&png)]).bytes(&png);
        let texture = Texture::parse(&file.0).expect("texture");
        let mip = &texture.images[0][0];
        assert_eq!((mip.width, mip.height), (2, 1));
        assert_eq!(mip.data, [10, 20, 30, 255, 10, 20, 30, 255]);
    }

    #[test]
    fn animated_textures_list_their_frames() {
        let file = header(9, 4)
            .tag("TEXB0003")
            .ints(&[1, RAW, 1, 2, 2, 0, 4, 4])
            .bytes(&[0; 4])
            .tag("TEXS0003")
            .ints(&[1, 2, 2, 0])
            .floats(&[0.1, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0]);
        let texture = Texture::parse(&file.0).expect("texture");
        let frame = Frame { image: 0, seconds: 0.1, origin: [0.0, 1.0], x_axis: [2.0, 0.0], y_axis: [0.0, 1.0] };
        assert_eq!(texture.frames, vec![frame]);
    }

    #[test]
    fn films_keep_their_file() {
        for file in [
            header(0, 34).tag("TEXB0003").ints(&[1, RAW, 1, 2, 2, 0, 0, 4]).bytes(b"ftyp"),
            header(0, 0).tag("TEXB0004").ints(&[1, RAW, 1, 1, 2, 2, 0, 0, 4]).bytes(b"ftyp"),
        ] {
            let texture = Texture::parse(&file.0).expect("film");
            assert_eq!(texture.video.as_deref(), Some(&b"ftyp"[..]));
            assert!(texture.images.is_empty() && texture.frames.is_empty());
        }
    }

    #[test]
    fn unknown_and_damaged_textures_are_refused() {
        assert!(matches!(Texture::parse(&header(99, 0).0), Err(Error::Unsupported(_))));
        let short = header(0, 0).tag("TEXB0003").ints(&[1, RAW, 1, 2, 2, 0, 0, 4]).bytes(&[0; 4]);
        assert!(matches!(Texture::parse(&short.0), Err(Error::Truncated)));
        let huge = Builder::default().tag("TEXV0005").tag("TEXI0001").ints(&[0, 0, i32::MAX, 1, 1, 1, 0]);
        assert!(matches!(Texture::parse(&huge.0), Err(Error::Format(_))));
        assert!(Texture::parse(b"GIF89a").is_err());
    }

    #[test]
    fn block_formats_round_up_to_whole_blocks() {
        assert_eq!(Format::Bc1.byte_length(5, 4), 16);
        assert_eq!(Format::Bc3.byte_length(1, 1), 16);
        assert_eq!(Format::Rg8.byte_length(3, 2), 12);
    }
}
