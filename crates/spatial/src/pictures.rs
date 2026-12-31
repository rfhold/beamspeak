//! Pictures in messages, as large as they fit on the phone.

use std::collections::HashMap;
use std::sync::Arc;

use beamspeak_core::{Attachment, FileId, FileState, Loaded};
use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::world::Client;

/// Twice as much as the phone shows, for dense screens.
const PIXELS: u32 = 560;

struct Drawn {
    id: FileId,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// Those of the conversation in view.
#[derive(Resource)]
pub struct Pictures {
    scope: String,
    full: Option<FileId>,
    /// Without a picture if it is on its way, or will never come.
    known: HashMap<FileId, Option<Handle<Image>>>,
    sender: UnboundedSender<Drawn>,
    receiver: UnboundedReceiver<Drawn>,
}

impl Default for Pictures {
    fn default() -> Self {
        let (sender, receiver) = unbounded_channel();
        Self {
            scope: String::new(),
            full: None,
            known: HashMap::new(),
            sender,
            receiver,
        }
    }
}

impl Pictures {
    /// Forgets those of another conversation.
    pub fn turn_to(&mut self, scope: &str) {
        if self.scope != scope {
            self.scope = scope.into();
            self.known.clear();
            self.full = None;
        }
    }

    pub fn full(&mut self, file: &Attachment, client: &Client) -> Option<Handle<Image>> {
        let id = file.content.id;
        if self.full != Some(id) {
            self.full = Some(id);
            self.known.insert(id, None);
            let file = file.clone();
            client.0.update(move |c| c.load_file(&file, &file.content));
        }
        self.known.get(&id).cloned().flatten()
    }

    /// The picture for this file. Asks for it if nobody has.
    pub fn of(&mut self, file: &Attachment, client: &Client) -> Option<Handle<Image>> {
        let glimpse = file.glimpse()?;
        if let Some(picture) = self.known.get(&glimpse.id) {
            return picture.clone();
        }
        self.known.insert(glimpse.id, None);
        let (file, glimpse) = (file.clone(), glimpse.clone());
        client
            .0
            .update(move |client| client.load_file(&file, &glimpse));
        None
    }

    /// Decodes it elsewhere, as that takes longer than a frame may.
    pub fn loaded(&self, loaded: Loaded) {
        if let FileState::Here(data) = loaded.state
            && self.known.contains_key(&loaded.id)
        {
            draw(loaded.id, data, self.sender.clone());
        }
    }

    /// Takes what was decoded. Returns whether there is something new to show.
    pub fn receive(&mut self, images: &mut Assets<Image>) -> bool {
        let mut is_new = false;
        while let Ok(drawn) = self.receiver.try_recv() {
            let Some(picture) = self.known.get_mut(&drawn.id) else {
                continue;
            };
            let size = Extent3d {
                width: drawn.width,
                height: drawn.height,
                depth_or_array_layers: 1,
            };
            *picture = Some(images.add(Image::new(
                size,
                TextureDimension::D2,
                drawn.pixels,
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::RENDER_WORLD,
            )));
            is_new = true;
        }
        is_new
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn draw(id: FileId, data: Arc<Vec<u8>>, sender: UnboundedSender<Drawn>) {
    std::thread::spawn(move || {
        if let Some(picture) = beamspeak_native::files::picture(&data, PIXELS) {
            let _ = sender.send(Drawn {
                id,
                width: picture.width(),
                height: picture.height(),
                pixels: picture.into_raw(),
            });
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn draw(id: FileId, data: Arc<Vec<u8>>, sender: UnboundedSender<Drawn>) {
    wasm_bindgen_futures::spawn_local(async move {
        if let Some((width, height, pixels)) = beamspeak_browser::picture(&data, PIXELS).await {
            let _ = sender.send(Drawn {
                id,
                width,
                height,
                pixels,
            });
        }
    });
}
