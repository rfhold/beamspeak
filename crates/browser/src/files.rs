//! Files from and for the user's device.

use beamspeak_core::{NewFile, is_huge};
use wasm_bindgen::prelude::*;
use web_sys::{Element, File};

#[wasm_bindgen(raw_module = "./files.js")]
extern "C" {
    type Known;

    #[wasm_bindgen(catch, js_name = read)]
    async fn look(file: &File) -> Result<Known, JsValue>;
    #[wasm_bindgen(catch)]
    async fn pixels(data: &[u8], most: u32) -> Result<Known, JsValue>;
    #[wasm_bindgen(method, getter)]
    fn data(this: &Known) -> Vec<u8>;
    #[wasm_bindgen(method, getter)]
    fn preview(this: &Known) -> Option<Vec<u8>>;
    #[wasm_bindgen(method, getter)]
    fn width(this: &Known) -> u32;
    #[wasm_bindgen(method, getter)]
    fn height(this: &Known) -> u32;
    #[wasm_bindgen(method, getter)]
    fn duration(this: &Known) -> f64;

    fn link(data: &[u8], media_type: &str) -> String;
    /// Frees the content behind a link.
    pub fn unlink(url: &str);
    fn save(url: &str, name: &str);
    fn pick(take: &JsValue);
    fn accept(take: &JsValue);
    fn on_view(see: &JsValue);
    /// See [`on_seen`].
    #[wasm_bindgen(js_name = watch)]
    pub fn watch_element(element: &Element);
}

/// Reads a file that the user wants to send, with a preview if browsers know
/// how to show it.
pub async fn read_file(file: &File) -> Result<NewFile, String> {
    let known = look(file).await.map_err(|_| "cannot be read")?;
    Ok(NewFile {
        name: file.name(),
        media_type: file.type_(),
        data: known.data(),
        preview: known.preview(),
        width: known.width(),
        height: known.height(),
        duration_ms: known.duration() as u32,
    })
}

/// The width, height and colors of a picture that someone sent, with its longer
/// side no longer than this.
pub async fn picture(data: &[u8], most: u32) -> Option<(u32, u32, Vec<u8>)> {
    if is_huge(data) {
        return None;
    }
    let picture = pixels(data, most).await.ok()?;
    Some((picture.width(), picture.height(), picture.data()))
}

/// An address for this content, until [`unlink`].
pub fn link_file(data: &[u8], media_type: &str) -> String {
    link(data, media_type)
}

/// Lets the user keep what is behind this link.
pub fn save_file(url: &str, name: &str) {
    save(url, name);
}

fn listener(take: impl Fn(Vec<File>) + 'static) -> JsValue {
    let take = move |files: js_sys::Array| {
        take(files.iter().map(JsCast::unchecked_into).collect());
    };
    Closure::<dyn Fn(js_sys::Array)>::new(take).into_js_value()
}

/// Lets the user choose files. Only possible right after they do something.
pub fn pick_files(take: impl Fn(Vec<File>) + 'static) {
    pick(&listener(take));
}

/// Takes files that the user drops or pastes, for as long as the page is open.
pub fn accept_files(take: impl Fn(Vec<File>) + 'static) {
    accept(&listener(take));
}

/// Calls this with every element of [`watch_element`] that comes into view.
pub fn on_seen(see: impl Fn(Element) + 'static) {
    on_view(&Closure::<dyn Fn(Element)>::new(see).into_js_value());
}
