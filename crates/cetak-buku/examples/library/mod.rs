//! All that `cetak-buku` needs from an image library, here with `gambaran`. The tests use it too.

use std::any::Any;
use std::fs::File;
use std::io::BufWriter;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

use cetak_buku::{Images, Page, Picture, Pixels, Under};
use gambaran::convert::{Space, Target};
use gambaran::core::pixel::SampleType;
use gambaran::edit;
use gambaran::{Image, OpenOptions, Samples, Source};

pub struct Library;

/// An image of the book, as the library has it.
struct Loaded {
    data: Arc<[u8]>,
    size: (u32, u32),
    has_alpha: bool,
}

impl Loaded {
    fn open(&self) -> Result<Image, String> {
        gambaran::open(
            Source::Bytes {
                name: None,
                data: Arc::clone(&self.data),
            },
            OpenOptions::default(),
        )
        .map_err(|error| error.to_string())
    }
}

fn into_pixels(image: Image) -> Result<Vec<u8>, String> {
    let (_, planes, _) = image.plane_handles().map_err(|error| error.to_string())?;
    drop(image);
    let planes = planes
        .into_iter()
        .map(|plane| match Arc::try_unwrap(plane) {
            Ok(plane) => plane.data,
            Err(shared) => shared.data.clone(),
        });
    Ok(planes
        .reduce(|mut all, plane| {
            all.extend(plane);
            all
        })
        .unwrap_or_default())
}

fn convert(image: &Image, space: Space, alpha: bool) -> Result<Image, String> {
    image
        .convert(Target {
            space: Some(space),
            alpha: Some(alpha),
            depth: Some(8),
            sample: Some(SampleType::Integer),
            ..Target::default()
        })
        .map_err(|error| error.to_string())
}

fn from_rgba(data: Vec<u8>, (width, height): (u32, u32)) -> Result<Image, String> {
    let shape = vec![height as usize, width as usize, 4];
    edit::from_samples(
        Samples::U8(data),
        shape,
        None,
        None,
        None,
        None,
        NonZeroUsize::MIN,
    )
    .map_err(|error| error.to_string())
}

impl Images for Library {
    fn open(&self, data: Vec<u8>) -> Result<Arc<dyn Picture>, String> {
        let data: Arc<[u8]> = data.into();
        let image = gambaran::open(
            Source::Bytes {
                name: None,
                data: Arc::clone(&data),
            },
            OpenOptions::default(),
        )
        .map_err(|error| error.to_string())?;
        Ok(Arc::new(Loaded {
            size: image.size(),
            has_alpha: image.has_alpha(),
            data,
        }))
    }

    fn resize(&self, pixels: Pixels, size: (u32, u32)) -> Result<Pixels, String> {
        let image = from_rgba(pixels.data, pixels.size)?;
        let options = image
            .resize_options("lanczos3", false)
            .map_err(|error| error.to_string())?;
        let resized = image
            .resize(size, options)
            .map_err(|error| error.to_string())?;
        let data = into_pixels(resized)?;
        Ok(Pixels { data, size })
    }
}

impl Picture for Loaded {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn has_alpha(&self) -> bool {
        self.has_alpha
    }

    fn pixels(&self) -> Result<Pixels, String> {
        let image = self.open()?;
        let rgba = convert(&image, Space::Rgb, true)?;
        let data = into_pixels(rgba)?;
        Ok(Pixels {
            data,
            size: self.size,
        })
    }
}

/// A flattened page image, 8 bits per channel (`1` = gray, `3` = RGB, `4` = RGBA).
pub struct Whole {
    pub data: Vec<u8>,
    pub size: (u32, u32),
    pub channels: usize,
}

impl Whole {
    #[allow(dead_code)]
    pub fn dimensions(&self) -> (u32, u32) {
        self.size
    }

    #[allow(dead_code)]
    pub fn height(&self) -> u32 {
        self.size.1
    }

    #[allow(dead_code)]
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    #[allow(dead_code)]
    pub fn to_rgb8(&self) -> Vec<u8> {
        match self.channels {
            1 => self
                .data
                .iter()
                .flat_map(|&gray| [gray, gray, gray])
                .collect(),
            3 => self.data.clone(),
            4 => self
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|&[r, g, b, _]| [r, g, b])
                .collect(),
            other => panic!("unsupported channel count: {other}"),
        }
    }

    #[allow(dead_code)]
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), String> {
        let color = match self.channels {
            1 => png::ColorType::Grayscale,
            3 => png::ColorType::Rgb,
            4 => png::ColorType::Rgba,
            other => return Err(format!("unsupported channel count: {other}")),
        };
        let file = File::create(path).map_err(|error| error.to_string())?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), self.size.0, self.size.1);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
        writer
            .write_image_data(&self.data)
            .map_err(|error| error.to_string())
    }
}

/// Decodes an encoded image into 8-bit bytes for tests.
#[allow(dead_code)]
pub fn open(bytes: &[u8]) -> Result<Whole, String> {
    let data: Arc<[u8]> = bytes.to_vec().into();
    let image = gambaran::open(Source::Bytes { name: None, data }, OpenOptions::default())
        .map_err(|error| error.to_string())?;
    let size = image.size();
    let has_alpha = image.has_alpha();
    let space = image.layout().space;
    if has_alpha {
        let rgba = convert(&image, Space::Rgb, true)?;
        return Ok(Whole {
            data: into_pixels(rgba)?,
            size,
            channels: 4,
        });
    }
    if space == Space::Gray {
        let gray = convert(&image, Space::Gray, false)?;
        return Ok(Whole {
            data: into_pixels(gray)?,
            size,
            channels: 1,
        });
    }
    let rgb = convert(&image, Space::Rgb, false)?;
    Ok(Whole {
        data: into_pixels(rgb)?,
        size,
        channels: 3,
    })
}

/// The page as one image.
pub fn whole(page: &Page) -> Result<Whole, String> {
    let under = page.under.as_ref().map(|under| {
        // What `open` has made is given back.
        let under: &dyn Any = &**under;
        under
            .downcast_ref::<Loaded>()
            .ok_or_else(|| "an image of another library".to_owned())
    });
    let under = under.transpose()?;
    let Some(over) = page.over.clone() else {
        let loaded = under.ok_or("an empty page")?;
        let image = loaded.open()?;
        let size = loaded.size;
        let space = image.layout().space;
        if loaded.has_alpha {
            let rgba = convert(&image, Space::Rgb, true)?;
            return Ok(Whole {
                data: into_pixels(rgba)?,
                size,
                channels: 4,
            });
        }
        if space == Space::Gray {
            let gray = convert(&image, Space::Gray, false)?;
            return Ok(Whole {
                data: into_pixels(gray)?,
                size,
                channels: 1,
            });
        }
        let rgb = convert(&image, Space::Rgb, false)?;
        return Ok(Whole {
            data: into_pixels(rgb)?,
            size,
            channels: 3,
        });
    };
    let size = over.size;
    // shortcut: 8 bits for each color, use a type with more once a book has such images.
    let under = match under {
        Some(loaded) => {
            let image = loaded.open()?;
            if image.layout().space == Space::Gray {
                let gray = convert(&image, Space::Gray, false)?;
                Some((into_pixels(gray)?, 1))
            } else {
                let rgb = convert(&image, Space::Rgb, false)?;
                Some((into_pixels(rgb)?, 3))
            }
        }
        None => None,
    };
    let under = under
        .as_ref()
        .map(|&(ref data, channels)| Under { data, channels });
    let flat = over.flat(under, false);
    Ok(Whole {
        data: flat.data,
        size,
        channels: flat.channels,
    })
}
