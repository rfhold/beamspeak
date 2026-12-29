//! Moving pictures, as the engine decodes them.

use std::collections::HashMap;
use std::sync::Arc;

use beamspeak_native::{Capture, Image as Picture};
use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};

use crate::Engine;
use crate::screens::Source;

/// In the order of [`beamspeak_native::ORDER`].
#[cfg(not(target_os = "android"))]
const FORMAT: TextureFormat = TextureFormat::Bgra8UnormSrgb;
#[cfg(target_os = "android")]
const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

pub fn plugin(_app: &mut App) {}

pub fn can_share_screens() -> bool {
    true
}

/// Nothing if the user changes their mind.
pub async fn choose_screen() -> Result<Option<Capture>, String> {
    beamspeak_capture::screen().await
}

pub async fn choose_camera() -> Result<Option<Capture>, String> {
    beamspeak_capture::camera().await.map(Some)
}

struct Film {
    image: Handle<Image>,
    last: Arc<Picture>,
}

fn size_of(picture: &Picture) -> UVec2 {
    UVec2::new(picture.width as u32, picture.height as u32)
}

/// The last picture of everything that is shared.
#[derive(Default)]
pub struct Films(HashMap<Source, Film>);

impl Films {
    /// Its last picture, and how large that is.
    pub fn of(&self, source: Source) -> Option<(Handle<Image>, UVec2)> {
        let film = self.0.get(&source)?;
        Some((film.image.clone(), size_of(&film.last)))
    }

    /// Takes new pictures from the engine, and forgets whatever is not in
    /// `shared`. The engine already plays the sound as loud as it should be.
    pub fn roll(
        &mut self,
        engine: &mut Engine,
        shared: &HashMap<Source, f32>,
        images: &mut Assets<Image>,
    ) {
        self.0.retain(|source, _| shared.contains_key(source));
        if !engine.pictures.has_changed().unwrap_or(false) {
            return;
        }
        let pictures = engine.pictures.borrow_and_update().clone();
        let others = pictures.others.into_iter();
        let others = others.map(|(number, it)| (Source::Other(number), it));
        let own = pictures.own.into_iter();
        let own = own.map(|(place, it)| (Source::Own(place), it));
        for (source, picture) in others.chain(own) {
            if shared.contains_key(&source) {
                self.show(source, picture, images);
            }
        }
    }

    fn show(&mut self, source: Source, picture: Arc<Picture>, images: &mut Assets<Image>) {
        if let Some(film) = self.0.get_mut(&source)
            && size_of(&film.last) == size_of(&picture)
        {
            if !Arc::ptr_eq(&film.last, &picture)
                && let Some(mut image) = images.get_mut(&film.image)
            {
                let pixels = image.data.get_or_insert_default();
                pixels.clone_from(&picture.pixels);
                film.last = picture;
            }
            return;
        }
        let UVec2 { x, y } = size_of(&picture);
        let size = Extent3d {
            width: x,
            height: y,
            depth_or_array_layers: 1,
        };
        let mut image = Image::new(
            size,
            TextureDimension::D2,
            picture.pixels.clone(),
            FORMAT,
            RenderAssetUsages::default(),
        );
        // With this, the next one goes into the same texture.
        image.texture_descriptor.usage |= TextureUsages::COPY_DST;
        let film = Film {
            image: images.add(image),
            last: picture,
        };
        self.0.insert(source, film);
    }
}
