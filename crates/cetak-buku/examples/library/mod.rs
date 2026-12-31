//! All that `cetak-buku` needs from an image library, here with `image`. The tests use it too.

use std::any::Any;
use std::sync::Arc;

use cetak_buku::{Images, Page, Picture, Pixels, Under};
use image::imageops::{FilterType, resize};
use image::{ColorType, DynamicImage, GenericImageView, Rgba, Rgba32FImage, RgbaImage};

pub struct Library;

/// An image of the book, as the library has it.
struct Loaded(DynamicImage);

impl Images for Library {
    fn open(&self, data: Vec<u8>) -> Result<Arc<dyn Picture>, String> {
        let image = image::load_from_memory(&data).map_err(|error| error.to_string())?;
        Ok(Arc::new(Loaded(image)))
    }

    fn resize(&self, pixels: Pixels, size: (u32, u32)) -> Result<Pixels, String> {
        let (width, height) = pixels.size;
        let image = RgbaImage::from_raw(width, height, pixels.data).ok_or("not enough pixels")?;
        // Multiplied with alpha, or the colors of clear pixels would be seen around the others. `image` wants
        // floats from 0 to 1.
        let image = Rgba32FImage::from_fn(width, height, |x, y| {
            let [r, g, b, a] = image
                .get_pixel(x, y)
                .0
                .map(|value| f32::from(value) / 255.0);
            Rgba([r * a, g * a, b * a, a])
        });
        let image = resize(&image, size.0, size.1, FilterType::Lanczos3);
        let byte = |value: f32| (value * 255.0).round() as u8;
        let plain = |&Rgba([r, g, b, a]): &Rgba<f32>| {
            let color = |value: f32| if a > 0.0 { byte(value / a) } else { 0 };
            [color(r), color(g), color(b), byte(a)]
        };
        let data = image.pixels().flat_map(plain).collect();
        Ok(Pixels { data, size })
    }
}

impl Picture for Loaded {
    fn size(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn has_alpha(&self) -> bool {
        self.0.color().has_alpha()
    }

    fn pixels(&self) -> Result<Pixels, String> {
        let (data, size) = (self.0.to_rgba8().into_raw(), self.size());
        Ok(Pixels { data, size })
    }
}

/// The page as one image.
pub fn whole(page: &Page) -> Result<DynamicImage, String> {
    let under = page.under.as_ref().map(|under| {
        // What `open` has made is given back.
        let under: &dyn Any = &**under;
        let Loaded(image) = under.downcast_ref().ok_or("an image of another library")?;
        Ok::<_, String>(image)
    });
    let under = under.transpose()?;
    let Some(over) = page.over.clone() else {
        return under.cloned().ok_or("an empty page".into());
    };
    let (width, height) = over.size;
    // shortcut: 8 bits for each color, use a type with more once a book has such images.
    let under = under.map(|image| match image.color() {
        ColorType::L8 | ColorType::L16 => (image.to_luma8().into_raw(), 1),
        _ => (image.to_rgb8().into_raw(), 3),
    });
    let under = under
        .as_ref()
        .map(|&(ref data, channels)| Under { data, channels });
    let flat = over.flat(under, false);
    let image = match flat.channels {
        1 => image::GrayImage::from_raw(width, height, flat.data).map(Into::into),
        _ => image::RgbImage::from_raw(width, height, flat.data).map(Into::into),
    };
    image.ok_or("not enough pixels".into())
}
