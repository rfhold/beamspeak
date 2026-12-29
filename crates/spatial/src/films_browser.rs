//! Moving pictures, which the browser decodes and plays the sound of.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use beamspeak_browser::{Capture, document};
use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::renderer::RenderQueue;
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};
use wasm_bindgen::prelude::*;
use web_sys::{HtmlVideoElement, MediaStream};

use crate::Engine;
use crate::screens::Source;

/// The longest side of a picture.
const MOST: u32 = 4096;

pub use beamspeak_browser::can_share_screens;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends = HtmlVideoElement)]
    type Video;
    #[wasm_bindgen(method, js_name = requestVideoFrameCallback)]
    fn on_next_picture(this: &Video, call: &JsValue);
}

thread_local! {
    /// Pictures on their way to the graphics card.
    static FRESH: RefCell<HashMap<AssetId<Image>, HtmlVideoElement>> = RefCell::default();
}

pub fn plugin(app: &mut App) {
    if let Some(renderer) = app.get_sub_app_mut(RenderApp) {
        renderer.add_systems(Render, copy.in_set(RenderSystems::PrepareResources));
    }
}

/// Nothing if the user changes their mind.
pub async fn choose_screen() -> Result<Option<Capture>, String> {
    known(Capture::screen().await)
}

pub async fn choose_camera() -> Result<Option<Capture>, String> {
    known(Capture::camera().await)
}

fn known(chosen: Result<Capture, String>) -> Result<Option<Capture>, String> {
    match chosen {
        Err(why) if why.is_empty() => Ok(None),
        chosen => chosen.map(Some),
    }
}

/// Plays a stream out of sight.
struct Player {
    stream: MediaStream,
    video: Video,
    /// Whether there is a picture that nobody took yet.
    is_fresh: Rc<Cell<bool>>,
}

impl Player {
    fn new(stream: MediaStream) -> Option<Self> {
        let video = document().create_element("video").ok()?;
        let video: Video = video.unchecked_into();
        video.set_muted(true);
        video.set_autoplay(true);
        // Phones would fill the screen with it otherwise.
        video.set_attribute("playsinline", "").ok()?;
        video.set_src_object(Some(&stream));
        let place = document().get_element_by_id("playback")?;
        place.append_child(&video).ok()?;
        let _ = video.play();
        let player = Self {
            stream,
            video,
            is_fresh: Rc::default(),
        };
        player.await_picture();
        Some(player)
    }

    fn await_picture(&self) {
        let is_fresh = self.is_fresh.clone();
        let call = Closure::once_into_js(move || is_fresh.set(true));
        self.video.on_next_picture(&call);
    }

    /// The size of a new picture, if there is one.
    fn take(&self) -> Option<UVec2> {
        if !self.is_fresh.take() {
            return None;
        }
        self.await_picture();
        let size = UVec2::new(self.video.video_width(), self.video.video_height());
        // Whoever shares it chooses that, and nobody shares anything larger.
        (size.min_element() > 0 && size.max_element() <= MOST).then_some(size)
    }

    fn set_volume(&self, volume: f32) {
        let volume = f64::from(volume.clamp(0.0, 1.0));
        if (self.video.volume() - volume).abs() > 0.01 {
            self.video.set_volume(volume);
        }
        if self.video.muted() != (volume == 0.0) {
            self.video.set_muted(volume == 0.0);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.video.set_src_object(None);
        self.video.remove();
    }
}

/// The last picture of everything that is shared.
#[derive(Default)]
pub struct Films {
    known: HashMap<Source, (Handle<Image>, UVec2)>,
    players: HashMap<Source, Player>,
}

impl Films {
    /// Its last picture, and how large that is.
    pub fn of(&self, source: Source) -> Option<(Handle<Image>, UVec2)> {
        self.known.get(&source).cloned()
    }

    /// Takes new pictures from the engine, and forgets whatever is not in
    /// `shared`, which has how loud each is.
    pub fn roll(
        &mut self,
        engine: &mut Engine,
        shared: &HashMap<Source, f32>,
        images: &mut Assets<Image>,
    ) {
        self.known.retain(|source, _| shared.contains_key(source));
        {
            let pictures = engine.pictures.borrow();
            let stream = |source: &Source| match source {
                Source::Other(number) => pictures.others.get(number),
                Source::Own(place) => pictures.own.get(place),
            };
            self.players.retain(|source, player| {
                shared.contains_key(source) && stream(source) == Some(&player.stream)
            });
            for source in shared.keys() {
                if !self.players.contains_key(source)
                    && let Some(player) = stream(source).cloned().and_then(Player::new)
                {
                    self.players.insert(*source, player);
                }
            }
        }
        for (source, player) in &self.players {
            player.set_volume(shared.get(source).copied().unwrap_or_default());
            let Some(size) = player.take() else {
                continue;
            };
            let is_same = |it: &&(Handle<Image>, UVec2)| it.1 == size;
            let image = match self.known.get(source).filter(is_same) {
                Some((image, _)) => image.clone(),
                None => {
                    let image = images.add(blank(size));
                    self.known.insert(*source, (image.clone(), size));
                    image
                }
            };
            let video = player.video.clone().unchecked_into();
            FRESH.with_borrow_mut(|fresh| fresh.insert(image.id(), video));
        }
    }
}

fn blank(size: UVec2) -> Image {
    let size = Extent3d {
        width: size.x,
        height: size.y,
        depth_or_array_layers: 1,
    };
    let mut image = Image::new_uninit(
        size,
        TextureDimension::D2,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    // What it takes to copy a video there.
    image.texture_descriptor.usage |= TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
    image
}

/// Copies pictures without this program ever touching their pixels.
fn copy(images: Res<RenderAssets<GpuImage>>, queue: Res<RenderQueue>) {
    FRESH.with_borrow_mut(|fresh| {
        fresh.retain(|id, video| {
            let Some(image) = images.get(*id) else {
                // Until its texture exists, unless the video has ended.
                return video.src_object().is_some();
            };
            let size = Extent3d {
                width: video.video_width(),
                height: video.video_height(),
                depth_or_array_layers: 1,
            };
            let room = image.texture.size();
            if (room.width, room.height) != (size.width, size.height) || video.ready_state() < 2 {
                return false;
            }
            let source = wgpu::CopyExternalImageSourceInfo {
                source: wgpu::ExternalImageSource::HTMLVideoElement(video.clone()),
                origin: wgpu::Origin2d::ZERO,
                flip_y: false,
            };
            let target = wgpu::CopyExternalImageDestInfo {
                texture: &*image.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
                color_space: wgpu::PredefinedColorSpace::Srgb,
                premultiplied_alpha: false,
            };
            queue.copy_external_image_to_texture(&source, target, size);
            false
        });
    });
}
