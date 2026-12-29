//! Files in messages, and those that the user is about to send.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use beamspeak_browser::{link_file, save_file, unlink, watch_element};
use beamspeak_core::{
    Attachment, FileId, FileKind, FileState, Loaded, MAX_FILES, NewFile, Sending, StoredFile,
    file_size, hex, is_huge,
};
use wasm_bindgen::prelude::*;
use web_sys::{Element, HtmlDialogElement, HtmlElement};

use crate::dom::{create, document, get, part, set, set_text};
use crate::page::{append, labelled};

/// How much to keep of what was loaded. Beyond that, old files are loaded again
/// when they are needed.
const MAX_KEPT: u64 = 300 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    View,
    Play,
    Save,
}

#[derive(Default)]
struct Files {
    /// Links to what was loaded, with its size. The newest are last.
    links: VecDeque<(FileId, String, u64)>,
    /// What the user wants with files that are on their way.
    wanted: HashMap<FileId, (Attachment, Use)>,
    viewed: Option<Attachment>,
}

thread_local! {
    static FILES: RefCell<Files> = RefCell::default();
}

fn known(file: &StoredFile) -> Option<String> {
    FILES.with_borrow(|files| {
        let mut links = files.links.iter();
        links.find(|it| it.0 == file.id).map(|it| it.1.clone())
    })
}

fn keep(id: FileId, url: String, size: u64) {
    FILES.with_borrow_mut(|files| {
        files.links.push_back((id, url, size));
        while files.links.len() > 1 && files.links.iter().map(|it| it.2).sum::<u64>() > MAX_KEPT {
            if let Some((_, url, _)) = files.links.pop_front() {
                unlink(&url);
            }
        }
    });
}

/// Forgets everything of a server that the user left.
pub fn clear() {
    let files = FILES.take();
    for (_, url, _) in files.links {
        unlink(&url);
    }
    let viewer = get::<HtmlDialogElement>("viewer");
    if viewer.open() {
        viewer.close();
    }
}

fn icon(name: &str) -> Element {
    create("i", &format!("icon {name}"))
}

fn button(class: &str, usage: &str, label: &str) -> Element {
    let button = create("button", class);
    set(&button, "type", "button");
    set(&button, "data-use", usage);
    set(&button, "aria-label", label);
    set(&button, "title", label);
    button
}

pub fn draw(files: &[Attachment]) -> Element {
    let list = create("div", "files");
    for file in files {
        let figure = create("figure", "");
        set(&figure, "data-file", &hex(&file.content.id));
        let kind = file.kind();
        if let Some(glimpse) = file.glimpse() {
            append(&figure, &picture(file, glimpse));
        }
        if kind != FileKind::Image || file.glimpse().is_none() {
            append(&figure, &card(file));
        }
        append(&list, &figure);
    }
    list
}

/// The preview, which opens or plays the file.
fn picture(file: &Attachment, glimpse: &StoredFile) -> Element {
    let name = &file.name;
    let picture = match file.kind() {
        FileKind::Video => button("picture", "play", &format!("Play {name}")),
        FileKind::Image => button("picture", "view", &format!("Open {name}")),
        _ => create("div", "picture"),
    };
    let (width, height) = file.fit(400.0, 300.0);
    let style = picture.unchecked_ref::<HtmlElement>().style();
    let _ = style.set_property("width", &format!("{width}px"));
    let _ = style.set_property("aspect-ratio", &format!("{width} / {height}"));
    if let Some(url) = known(glimpse) {
        fill(&picture, &url);
    } else {
        set(&picture, "data-glimpse", &hex(&glimpse.id));
        watch_element(&picture);
    }
    if file.kind() == FileKind::Video {
        append(&picture, &icon("play"));
    }
    picture
}

fn fill(picture: &Element, url: &str) {
    let image = create("img", "");
    // The button says what it is.
    set(&image, "alt", "");
    set(&image, "src", url);
    let _ = picture.prepend_with_node_1(&image);
}

fn card(file: &Attachment) -> Element {
    let name = &file.name;
    let card = create("div", "card");
    if file.kind() == FileKind::Sound || file.kind() == FileKind::Video && file.glimpse().is_none()
    {
        let play = button("", "play", &format!("Play {name}"));
        append(&play, &icon("play"));
        append(&card, &play);
    } else {
        append(&card, &icon("file"));
    }
    let words = create("div", "");
    append(&words, &labelled("strong", "", name));
    append(&words, &labelled("small", "", &file.describe()));
    append(&card, &words);
    let save = button("quiet", "save", &format!("Save {name}"));
    append(&save, &icon("download"));
    append(&card, &save);
    card
}

fn find(attribute: &str, id: &FileId) -> Vec<Element> {
    let found = document().query_selector_all(&format!("[{attribute}=\"{}\"]", hex(id)));
    let Ok(found) = found else {
        return Vec::new();
    };
    let found = (0..found.length()).filter_map(|index| found.get(index));
    found.map(JsCast::unchecked_into).collect()
}

/// Says this wherever the file is shown.
fn note(file: &Attachment, words: &str) {
    for shown in find("data-file", &file.content.id) {
        if let Ok(Some(note)) = shown.query_selector("small") {
            set_text(&note, words);
        }
    }
}

/// What a button in a file of a message, or in the viewer, is for.
pub fn use_of(button: &Element) -> Option<Use> {
    match button.get_attribute("data-use").as_deref()? {
        "view" => Some(Use::View),
        "play" => Some(Use::Play),
        "save" => Some(Use::Save),
        _ => None,
    }
}

pub fn viewed() -> Option<Attachment> {
    FILES.with_borrow(|files| files.viewed.clone())
}

/// Does that with a file. Returns whether it has to be loaded for that, after
/// which [`loaded`] goes on.
pub fn want(file: &Attachment, usage: Use) -> bool {
    if usage == Use::View {
        view(file);
    }
    if let Some(url) = known(&file.content) {
        fulfil(file, usage, &url);
        return false;
    }
    FILES.with_borrow_mut(|files| {
        let wanted = (file.clone(), usage);
        files.wanted.insert(file.content.id, wanted);
    });
    note(file, "Loading");
    true
}

/// Shows it as large as there is room, at first only its preview.
fn view(file: &Attachment) {
    let viewer = get::<HtmlDialogElement>("viewer");
    set(&viewer, "data-file", &hex(&file.content.id));
    set_text(&part("viewer", "strong"), &file.name);
    set_text(&part("viewer", "small"), &file.describe());
    let image = part::<Element>("viewer", "img");
    set(&image, "alt", &file.name);
    match file.glimpse().and_then(known) {
        Some(url) => set(&image, "src", &url),
        None => drop(image.remove_attribute("src")),
    }
    // Keeps its place while the sharp one takes over.
    if file.width > 0 && file.height > 0 {
        set(&image, "width", &file.width.to_string());
        set(&image, "height", &file.height.to_string());
    } else {
        let _ = image.remove_attribute("width");
        let _ = image.remove_attribute("height");
    }
    FILES.with_borrow_mut(|files| files.viewed = Some(file.clone()));
    if !viewer.open() {
        let _ = viewer.show_modal();
    }
}

fn fulfil(file: &Attachment, usage: Use, url: &str) {
    note(file, &file.describe());
    // Whatever else it is for now.
    if viewed().is_some_and(|it| it.content.id == file.content.id) {
        set(&part("viewer", "img"), "src", url);
    }
    match usage {
        Use::View => {}
        Use::Save => save_file(url, &file.name),
        Use::Play => {
            for figure in find("data-file", &file.content.id) {
                play(&figure, file, url);
            }
        }
    }
}

fn play(figure: &Element, file: &Attachment, url: &str) {
    let is_video = file.kind() == FileKind::Video;
    let player = create(if is_video { "video" } else { "audio" }, "");
    for name in ["controls", "autoplay", "playsinline"] {
        set(&player, name, "");
    }
    set(&player, "src", url);
    if let Ok(Some(before)) = figure.query_selector("video, audio") {
        before.remove();
    }
    if let Ok(Some(picture)) = figure.query_selector(".picture") {
        picture.remove();
    }
    let _ = figure.prepend_with_node_1(&player);
}

/// Goes on with a file as it arrives.
pub fn loaded(loaded: &Loaded) {
    let id = &loaded.id;
    let glimpses = find("data-glimpse", id);
    let wanted = FILES.with_borrow(|files| files.wanted.get(id).cloned());
    match &loaded.state {
        FileState::Loading(percent) => {
            if let Some((file, _)) = wanted {
                note(&file, &format!("Loading {percent}%"));
            }
        }
        FileState::Here(data) => {
            // Browsers may only take it for what we know to be harmless.
            let is_shown = |file: &&Attachment| file.kind() != FileKind::Other;
            let media_type = match &wanted {
                Some((file, _)) => Some(file).filter(is_shown).map(|it| &*it.media_type),
                None => Some("image/jpeg"),
            };
            let url = link_file(data, media_type.unwrap_or("application/octet-stream"));
            let is_picture = |it: &(Attachment, Use)| it.0.kind() == FileKind::Image;
            if wanted.as_ref().is_none_or(is_picture) && is_huge(data) {
                for picture in glimpses {
                    let _ = picture.class_list().add_1("huge");
                }
                match &wanted {
                    // The link has to last until the browser is done with it.
                    Some((file, Use::Save)) => save_file(&url, &file.name),
                    _ => unlink(&url),
                }
                if let Some((file, _)) = &wanted {
                    note(file, "Too large to show");
                }
                FILES.with_borrow_mut(|files| files.wanted.remove(id));
                return;
            }
            keep(*id, url.clone(), data.len() as u64);
            for picture in glimpses {
                let _ = picture.remove_attribute("data-glimpse");
                fill(&picture, &url);
            }
            if let Some((file, usage)) = wanted {
                fulfil(&file, usage, &url);
            }
        }
        FileState::Gone => {
            for picture in glimpses {
                let _ = picture.class_list().add_1("gone");
            }
            if let Some((file, _)) = &wanted {
                note(file, "Not available any more");
            }
        }
    }
    if !matches!(loaded.state, FileState::Loading(_)) {
        FILES.with_borrow_mut(|files| files.wanted.remove(id));
    }
}

/// What the user is about to send.
#[derive(Default)]
pub struct Attached {
    last_id: u32,
    /// Those that are not read yet have no content.
    files: Vec<(u32, Option<NewFile>)>,
}

impl Attached {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn is_ready(&self) -> bool {
        self.files.iter().all(|it| it.1.is_some())
    }

    /// Announces a file. [`Self::put`] brings its content.
    pub fn add(&mut self, name: &str, size: u64) -> Result<u32, String> {
        if self.files.len() == MAX_FILES {
            return Err(format!("A message can have {MAX_FILES} files"));
        }
        self.last_id += 1;
        self.files.push((self.last_id, None));
        let item = create("li", "");
        set(&item, "data-id", &self.last_id.to_string());
        append(&item, &icon("file"));
        let words = create("div", "");
        append(&words, &labelled("strong", "", name));
        append(&words, &labelled("small", "", &file_size(size)));
        append(&item, &words);
        let label = format!("Do not send {name}");
        append(&item, &button("quiet", "remove", &label));
        append(
            &item.last_element_child().expect("a button"),
            &icon("close"),
        );
        append(&get("attached"), &item);
        self.show();
        Ok(self.last_id)
    }

    fn item(id: u32) -> Option<Element> {
        let selector = format!("#attached [data-id=\"{id}\"]");
        document().query_selector(&selector).ok().flatten()
    }

    /// The user may have removed it meanwhile.
    pub fn put(&mut self, id: u32, file: NewFile) {
        let Some(slot) = self.files.iter_mut().find(|it| it.0 == id) else {
            return;
        };
        if let (Some(preview), Some(item)) = (&file.preview, Self::item(id)) {
            let url = link_file(preview, "image/jpeg");
            let image = create("img", "");
            set(&image, "alt", "");
            set(&image, "src", &url);
            if let Some(icon) = item.first_element_child() {
                let _ = icon.replace_with_with_node_1(&image);
            }
        }
        slot.1 = Some(file);
    }

    pub fn remove(&mut self, id: u32) {
        self.files.retain(|it| it.0 != id);
        if let Some(item) = Self::item(id) {
            if let Ok(Some(image)) = item.query_selector("img") {
                unlink(&image.get_attribute("src").unwrap_or_default());
            }
            item.remove();
        }
        self.show();
    }

    pub fn take(&mut self) -> Vec<NewFile> {
        let files = self.files.clone();
        for (id, _) in &files {
            self.remove(*id);
        }
        files.into_iter().filter_map(|it| it.1).collect()
    }

    fn show(&self) {
        get::<HtmlElement>("attached").set_hidden(self.files.is_empty());
    }
}

/// Shows the messages whose files are on their way.
pub fn show_sending(sending: &[Sending]) {
    let list = get::<HtmlElement>("sending");
    list.set_hidden(sending.is_empty());
    let items = list.children();
    let same = items.length() as usize == sending.len()
        && sending.iter().enumerate().all(|(index, it)| {
            let id = items.item(index as u32);
            let id = id.and_then(|it| it.get_attribute("data-id"));
            id == Some(it.id.to_string())
        });
    if !same {
        list.set_text_content(None);
        for it in sending {
            let item = create("li", "");
            set(&item, "data-id", &it.id.to_string());
            append(&item, &labelled("span", "", ""));
            append(&item, &create("i", "progress"));
            let cancel = button("quiet", "cancel", &format!("Do not send {}", it.name));
            append(&cancel, &icon("close"));
            append(&item, &cancel);
            append(&list, &item);
        }
    }
    for (index, it) in sending.iter().enumerate() {
        let Some(item) = items.item(index as u32) else {
            continue;
        };
        if let Some(words) = item.first_element_child() {
            set_text(&words, &format!("Sending {}", it.name));
        }
        if let Ok(Some(progress)) = item.query_selector(".progress") {
            let style = progress.unchecked_ref::<HtmlElement>().style();
            let _ = style.set_property("--done", &(f32::from(it.percent) / 100.0).to_string());
        }
    }
}
