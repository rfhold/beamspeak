//! Files in messages: those that people sent, and those that the user adds.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use beamspeak_core::{
    Attachment, FileId, FileKind, FileState, Loaded, MAX_FILES, NewFile, State, file_size, hex,
};
use beamspeak_native::files::{
    Player, download_folder, free_path, look, picture, read, read_picture, save,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Canvas, ClipboardEntry, ClipboardItem, Context, Corners, Div, FocusHandle,
    KeyDownEvent, ObjectFit, PathPromptOptions, RenderImage, SharedString, TestSupportExt, Window,
    black, canvas, div, img, px, white,
};
use image::Frame;

use crate::Command;
use crate::app::BeamSpeak;
use crate::assets::Glyph;
use crate::theme::bright;

/// How large pictures are in messages, at most.
const ROOM: (f32, f32) = (400., 300.);
/// In pixels, as many screens have two for each unit.
const SMALL: u32 = 800;
const LARGE: u32 = 2560;
const TINY: u32 = 96;
/// More are only kept while they are in view.
const MAX_PICTURES: usize = 48;

/// What to do with a file once it is there.
enum Use {
    View,
    Play,
    Save(PathBuf),
}

enum Picture {
    Loading,
    Here {
        image: Arc<RenderImage>,
        /// When it was drawn last. See [`Files::turn`].
        seen: u64,
    },
    /// Not one that can be shown here.
    Unreadable,
    Gone,
}

/// What the user adds to a message.
struct Attached {
    id: usize,
    name: String,
    size: u64,
    /// Absent until it was read.
    content: Option<NewFile>,
    image: Option<Arc<RenderImage>>,
}

struct Viewed {
    file: Attachment,
    /// Until then, there is only the small one.
    image: Option<Arc<RenderImage>>,
}

pub(crate) struct Files {
    /// Those in messages, by the id of what they are made from.
    pictures: HashMap<FileId, Picture>,
    /// Counts how often messages were drawn.
    turn: u64,
    wanted: Vec<(Attachment, Use)>,
    /// How many percent of those are there.
    loading: HashMap<FileId, u8>,
    gone: HashSet<FileId>,
    viewed: Option<Viewed>,
    attached: Vec<Attached>,
    last_id: usize,
    /// Why something did not work.
    problem: String,
    player: Player,
    focus: FocusHandle,
}

impl Files {
    pub fn new(cx: &mut Context<BeamSpeak>) -> Self {
        // Nothing that was played stays behind.
        cx.on_app_quit(|this: &mut BeamSpeak, _| {
            this.files.player = Player::default();
            async {}
        })
        .detach();
        Self {
            pictures: HashMap::new(),
            turn: 0,
            wanted: Vec::new(),
            loading: HashMap::new(),
            gone: HashSet::new(),
            viewed: None,
            attached: Vec::new(),
            last_id: 0,
            problem: String::new(),
            player: Player::default(),
            focus: cx.focus_handle(),
        }
    }

    pub fn has_attached(&self) -> bool {
        !self.attached.is_empty()
    }

    /// Whether everything that the user added was read.
    pub fn is_ready(&self) -> bool {
        self.attached.iter().all(|it| it.content.is_some())
    }

    pub fn take_attached(&mut self) -> Vec<NewFile> {
        self.problem.clear();
        let attached = std::mem::take(&mut self.attached).into_iter();
        attached.filter_map(|it| it.content).collect()
    }

    /// Forgets what the user wanted from a server that they left.
    pub fn leave(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.wanted.clear();
        self.loading.clear();
        self.stop_viewing(window, cx);
        self.problem.clear();
    }

    fn stop_viewing(&mut self, window: Option<&mut Window>, cx: &mut App) {
        let viewed = self.viewed.take();
        if let Some(image) = viewed.and_then(|it| it.image) {
            cx.drop_image(image, window);
        }
    }

    fn image(&self, file: &Attachment) -> Option<&Arc<RenderImage>> {
        match self.pictures.get(&file.glimpse()?.id)? {
            Picture::Here { image, .. } => Some(image),
            _ => None,
        }
    }

    /// Makes room for others, but keeps what is in view.
    fn clear_up(&mut self, cx: &mut App) {
        let turn = self.turn;
        let mut old: Vec<_> = self
            .pictures
            .iter()
            .filter_map(|(id, it)| match it {
                Picture::Here { seen, .. } => Some((*seen, *id)),
                _ => None,
            })
            .collect();
        old.sort_unstable();
        let excess = old.len().saturating_sub(MAX_PICTURES);
        for (_, id) in old.into_iter().take(excess).filter(|it| it.0 + 1 < turn) {
            if let Some(Picture::Here { image, .. }) = self.pictures.remove(&id) {
                cx.drop_image(image, None);
            }
        }
    }
}

fn render(data: &[u8], most: u32) -> Option<Arc<RenderImage>> {
    let mut picture = picture(data, most)?;
    // The other way round than everywhere else.
    for pixel in picture.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(picture)])))
}

/// What the user does with files.
impl BeamSpeak {
    /// Loads small pictures of what is in view.
    pub(crate) fn glimpse(&mut self, files: &[Attachment]) {
        for file in files {
            let Some(glimpse) = file.glimpse() else {
                continue;
            };
            match self.files.pictures.get_mut(&glimpse.id) {
                Some(Picture::Here { seen, .. }) => *seen = self.files.turn,
                Some(_) => {}
                None => {
                    self.files.pictures.insert(glimpse.id, Picture::Loading);
                    self.send(Command::LoadFile(file.clone(), glimpse.clone()));
                }
            }
        }
    }

    pub(crate) fn begin_messages(&mut self) {
        self.files.turn += 1;
    }

    /// Asks again for what is missing, as the last connection may have taken
    /// the answer with it. The client knows what is still on its way.
    pub(crate) fn load_again(&mut self) {
        let is_loading = |it: &Picture| matches!(it, Picture::Loading);
        self.files.pictures.retain(|_, it| !is_loading(it));
        for (file, _) in &self.files.wanted {
            self.send(Command::LoadFile(file.clone(), file.content.clone()));
        }
    }

    pub(crate) fn file_loaded(&mut self, Loaded { id, state }: Loaded, cx: &mut Context<Self>) {
        let files = &mut self.files;
        let data = match state {
            FileState::Loading(percent) => {
                if files.wanted.iter().any(|it| it.0.content.id == id) {
                    files.loading.insert(id, percent);
                }
                return;
            }
            FileState::Gone => {
                files.loading.remove(&id);
                files.wanted.retain(|it| it.0.content.id != id);
                files.gone.insert(id);
                if let Some(picture) = files.pictures.get_mut(&id) {
                    *picture = Picture::Gone;
                }
                return;
            }
            FileState::Here(data) => data,
        };
        files.loading.remove(&id);
        let wanted = std::mem::take(&mut files.wanted).into_iter();
        let (now, later) = wanted.partition(|it| it.0.content.id == id);
        files.wanted = later;
        if let Some(Picture::Loading) = files.pictures.get(&id) {
            let content = data.clone();
            self.in_background(
                move || render(&content, SMALL),
                move |this, image, cx| {
                    let picture = match image {
                        Some(image) => Picture::Here {
                            image,
                            seen: this.files.turn,
                        },
                        None => Picture::Unreadable,
                    };
                    this.files.pictures.insert(id, picture);
                    this.files.clear_up(cx);
                },
                cx,
            );
        }
        for (file, usage) in now {
            self.use_data(&file, usage, data.clone(), cx);
        }
    }

    fn use_data(
        &mut self,
        file: &Attachment,
        usage: Use,
        data: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        match usage {
            Use::View => self.in_background(
                move || render(&data, LARGE),
                {
                    let id = file.content.id;
                    move |this, image, _| {
                        let viewed = this.files.viewed.as_mut();
                        if let Some(viewed) = viewed.filter(|it| it.file.content.id == id) {
                            viewed.image = image;
                        }
                    }
                },
                cx,
            ),
            Use::Play => {
                if let Err(err) = self.files.player.play(file, &data) {
                    self.files.problem = format!("{} cannot be played: {err}", file.name);
                }
            }
            Use::Save(path) => {
                let name = file.name.clone();
                self.in_background(
                    move || save(&path, &data),
                    move |this, saved, _| {
                        if let Err(err) = saved {
                            this.files.problem = format!("{name} cannot be saved: {err}");
                        }
                    },
                    cx,
                );
            }
        }
    }

    /// Does this without holding up the window, and then that.
    fn in_background<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            let _ = this.update(cx, |this, cx| {
                then(this, done, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn want(&mut self, file: &Attachment, usage: Use, cx: &mut Context<Self>) {
        let id = file.content.id;
        self.files.gone.remove(&id);
        self.files.problem.clear();
        let is_same = |it: &(Attachment, Use)| {
            it.0.content.id == id && std::mem::discriminant(&it.1) == std::mem::discriminant(&usage)
        };
        self.files.wanted.retain(|it| !is_same(it));
        self.files.wanted.push((file.clone(), usage));
        self.files.loading.entry(id).or_default();
        self.send(Command::LoadFile(file.clone(), file.content.clone()));
        cx.notify();
    }

    fn view(&mut self, file: &Attachment, window: &mut Window, cx: &mut Context<Self>) {
        self.files.stop_viewing(Some(window), cx);
        self.files.viewed = Some(Viewed {
            file: file.clone(),
            image: None,
        });
        self.files.focus.focus(window, cx);
        self.want(file, Use::View, cx);
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.stop_viewing(Some(window), cx);
        self.files.wanted.retain(|it| !matches!(it.1, Use::View));
        self.inputs
            .message
            .update(cx, |message, cx| message.focus(window, cx));
        cx.notify();
    }

    /// Asks where to, for one file by name and for several by folder.
    pub(crate) fn save_files(&mut self, files: Vec<Attachment>, cx: &mut Context<Self>) {
        let folder = download_folder();
        if let [file] = &files[..] {
            let file = file.clone();
            let path = cx.prompt_for_new_path(&folder, Some(&file.name));
            cx.spawn(async move |this, cx| {
                let path = path.await;
                let _ = this.update(cx, |this, cx| match path {
                    Ok(Ok(Some(path))) => this.want(&file, Use::Save(path), cx),
                    Ok(Err(err)) => this.complain(format!("cannot save files: {err}"), cx),
                    _ => {}
                });
            })
            .detach();
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Save here".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            let _ = this.update(cx, |this, cx| match paths {
                Ok(Ok(Some(paths))) => {
                    let mut taken = HashSet::new();
                    for (file, folder) in files.iter().zip(paths.iter().cycle()) {
                        let path = free_path(folder, &file.name, &taken);
                        taken.insert(path.clone());
                        this.want(file, Use::Save(path), cx);
                    }
                }
                Ok(Err(err)) => this.complain(format!("cannot save files: {err}"), cx),
                _ => {}
            });
        })
        .detach();
    }

    fn complain(&mut self, problem: String, cx: &mut Context<Self>) {
        self.files.problem = problem;
        cx.notify();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            let _ = this.update(cx, |this, cx| match paths {
                Ok(Ok(Some(paths))) => this.attach(&paths, cx),
                Ok(Err(err)) => this.complain(format!("cannot choose files: {err}"), cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Adds these to the message that the user is writing.
    pub(crate) fn attach(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.files.problem.clear();
        for path in paths {
            match look(path) {
                Ok((name, size)) => {
                    let path = path.clone();
                    self.add_file(name, size, move || read(&path), cx);
                }
                Err(why) => self.complain(why, cx),
            }
        }
    }

    /// Returns whether there was something else than text.
    pub(crate) fn paste(&mut self, clipboard: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let entries = clipboard.entries();
        let paths = entries.iter().find_map(|it| match it {
            ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
            _ => None,
        });
        if let Some(paths) = paths.filter(|it| !it.is_empty()) {
            self.attach(paths, cx);
            return true;
        }
        // Office programs add a picture of the text.
        let is_text = |it: &ClipboardEntry| matches!(it, ClipboardEntry::String(_));
        if entries.iter().any(is_text) {
            return false;
        }
        let mut any = false;
        self.files.problem.clear();
        for entry in entries {
            if let ClipboardEntry::Image(image) = entry {
                let data = image.bytes.clone();
                let (name, size) = ("picture".into(), data.len() as u64);
                self.add_file(name, size, move || read_picture(data), cx);
                any = true;
            }
        }
        any
    }

    fn add_file(
        &mut self,
        name: String,
        size: u64,
        read: impl FnOnce() -> Result<NewFile, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.in_view() else {
            return;
        };
        if let Err(why) = state.check_file(&name, size) {
            return self.complain(why, cx);
        }
        if self.files.attached.len() >= MAX_FILES {
            return self.complain(format!("A message can have {MAX_FILES} files"), cx);
        }
        self.files.last_id += 1;
        let id = self.files.last_id;
        self.files.attached.push(Attached {
            id,
            name,
            size,
            content: None,
            image: None,
        });
        self.in_background(
            move || {
                let content = read()?;
                let shown = content.preview.as_ref().unwrap_or(&content.data);
                let is_picture = content.width > 0;
                let image = is_picture.then(|| render(shown, TINY)).flatten();
                Ok((content, image))
            },
            move |this, read, _| {
                let files = &mut this.files;
                match read {
                    Ok((content, image)) => {
                        // Unless the user removed it again.
                        if let Some(file) = files.attached.iter_mut().find(|it| it.id == id) {
                            file.size = content.data.len() as u64;
                            file.content = Some(content);
                            file.image = image;
                        }
                    }
                    Err(why) => {
                        files.attached.retain(|it| it.id != id);
                        files.problem = why;
                    }
                }
            },
            cx,
        );
        cx.notify();
    }
}

/// How files look.
impl BeamSpeak {
    pub(crate) fn message_files(
        &self,
        files: &[Attachment],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let any = !files.is_empty();
        let shown = files.iter().map(|it| self.file(it, cx));
        let shown: Vec<_> = shown.collect();
        any.then(|| {
            h_flex()
                .flex_wrap()
                .items_start()
                .gap_2()
                .py_1()
                .children(shown)
                .into_any_element()
        })
    }

    fn file(&self, file: &Attachment, cx: &mut Context<Self>) -> AnyElement {
        let kind = file.kind();
        let glimpse = file
            .glimpse()
            .and_then(|it| self.files.pictures.get(&it.id));
        let is_unreadable = matches!(glimpse, Some(Picture::Unreadable));
        let has_picture = file.glimpse().is_some() && !is_unreadable;
        match kind {
            FileKind::Image if has_picture => self.picture(file, cx).into_any_element(),
            FileKind::Video if has_picture => v_flex()
                .gap_1()
                .child(self.picture(file, cx))
                .child(self.card(file, cx))
                .into_any_element(),
            _ => self.card(file, cx).into_any_element(),
        }
    }

    fn picture(&self, file: &Attachment, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (width, height) = file.fit(ROOM.0, ROOM.1);
        let is_video = file.kind() == FileKind::Video;
        let muted = cx.theme().muted_foreground;
        let id = file.glimpse().map(|it| it.id).unwrap_or_default();
        let is_gone = matches!(self.files.pictures.get(&id), Some(Picture::Gone));
        let image = self.files.image(file).cloned();
        let play = is_video.then(|| {
            let round = div().p_3().rounded_full().bg(black().opacity(0.65));
            let round = round.child(Icon::new(Glyph::Play).text_color(white()));
            let middle = h_flex().absolute().inset_0().justify_center();
            middle.items_center().child(round)
        });
        let label = match is_video {
            true => format!("Play {}", file.name),
            false => format!("View {}", file.name),
        };
        let file = file.clone();
        div()
            .id(named("picture", &file))
            .aria_label(SharedString::from(label))
            .relative()
            .w(px(width))
            .h(px(height))
            .max_w_full()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(cx.theme().muted)
            .cursor_pointer()
            .children(image.map(|it| {
                img(it)
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .rounded(px(10.))
            }))
            .when(is_gone, |it| {
                let words = div().text_xs().text_color(muted).child(GONE);
                let middle = h_flex().absolute().inset_0().justify_center();
                it.child(middle.items_center().child(words))
            })
            .children(play)
            .on_click(cx.listener(move |this, _, window, cx| match is_video {
                true => this.want(&file, Use::Play, cx),
                false => this.view(&file, window, cx),
            }))
            .test_support()
    }

    fn card(&self, file: &Attachment, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let plays = matches!(file.kind(), FileKind::Video | FileKind::Sound);
        let start = match plays {
            true => {
                let file = file.clone();
                Button::new(named("play", &file))
                    .ghost()
                    .small()
                    .icon(Glyph::Play)
                    .tooltip("Play")
                    .accessibility_label(format!("Play {}", file.name))
                    .on_click(cx.listener(move |this, _, _, cx| this.want(&file, Use::Play, cx)))
                    .into_any_element()
            }
            // As wide as the button.
            false => h_flex()
                .flex_none()
                .w_6()
                .justify_center()
                .child(Icon::new(Glyph::File).text_color(theme.muted_foreground))
                .into_any_element(),
        };
        let saved = file.clone();
        h_flex()
            .w(px(320.))
            .max_w_full()
            .px_3()
            .py_2()
            .gap_3()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(start)
            .child(self.about(file, cx))
            .child(
                Button::new(named("save", file))
                    .ghost()
                    .small()
                    .icon(Glyph::Download)
                    .tooltip("Save")
                    .accessibility_label(format!("Save {}", file.name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save_files(vec![saved.clone()], cx);
                    })),
            )
    }

    /// Its name, and how it is.
    fn about(&self, file: &Attachment, cx: &App) -> Div {
        let id = &file.content.id;
        let note = match self.files.loading.get(id) {
            _ if self.files.gone.contains(id) => GONE.into(),
            Some(percent) => format!("Loading, {percent}%"),
            None => file.describe(),
        };
        two_lines(file.name.clone(), note, cx)
    }

    /// One picture in the whole window.
    pub(crate) fn viewer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Viewed { file, image } = self.files.viewed.as_ref()?;
        let image = image.as_ref().or_else(|| self.files.image(file)).cloned();
        let saved = file.clone();
        let footer = h_flex()
            .flex_none()
            .px_5()
            .py_2()
            .gap_2()
            .bg(cx.theme().background)
            .child(self.about(file, cx))
            .child(
                Button::new("save-viewed")
                    .ghost()
                    .small()
                    .icon(Glyph::Download)
                    .tooltip("Save")
                    .accessibility_label("Save")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save_files(vec![saved.clone()], cx);
                    })),
            )
            .child(
                Button::new("close-viewer")
                    .ghost()
                    .small()
                    .icon(Glyph::Close)
                    .tooltip("Close")
                    .accessibility_label("Close")
                    .on_click(cx.listener(|this, _, window, cx| this.close_viewer(window, cx))),
            );
        let picture = div()
            .id("viewed")
            .flex_1()
            .min_h_0()
            .w_full()
            .children(image.map(|it| painted(it, ObjectFit::ScaleDown).size_full()))
            .on_click(cx.listener(|this, _, window, cx| this.close_viewer(window, cx)));
        let close = cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.close_viewer(window, cx);
            }
        });
        Some(
            v_flex()
                .track_focus(&self.files.focus)
                .on_key_down(close)
                .absolute()
                .inset_0()
                .occlude()
                .bg(black())
                .child(picture)
                .child(footer),
        )
    }

    pub(crate) fn attach_button(&self, state: &State, cx: &mut Context<Self>) -> Option<Button> {
        let may_attach = state.file_limit > 0 && state.closed.is_none();
        may_attach.then(|| {
            Button::new("attach")
                .ghost()
                .icon(Glyph::Paperclip)
                .tooltip("Add files")
                .accessibility_label("Add files")
                .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)))
        })
    }

    /// What goes along with the next message, and what is on its way.
    pub(crate) fn outgoing(&self, state: &State, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut chips = Vec::new();
        for sending in &state.sending {
            let id = sending.id;
            let channel = state.channel.clone();
            let cancel = Button::new(("cancel-sending", id as usize))
                .ghost()
                .xsmall()
                .icon(Glyph::Close)
                .accessibility_label(format!("Do not send {}", sending.name))
                .on_click(cx.listener(move |this, _, _, _| {
                    this.send(Command::CancelSending(channel.clone(), id));
                }));
            let note = format!("Sending, {}%", sending.percent);
            let words = two_lines(sending.name.clone(), note, cx);
            chips.push(chip(cx).child(words).child(cancel).into_any_element());
        }
        for file in &self.files.attached {
            let id = file.id;
            let start = match &file.image {
                Some(image) => img(image.clone())
                    .flex_none()
                    .size(px(36.))
                    .rounded(px(6.))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => Icon::new(Glyph::File)
                    .text_color(cx.theme().muted_foreground)
                    .into_any_element(),
            };
            let note = match file.content {
                Some(_) => file_size(file.size),
                None => "Reading".into(),
            };
            let remove = Button::new(("remove-file", id))
                .ghost()
                .xsmall()
                .icon(Glyph::Close)
                .accessibility_label(format!("Remove {}", file.name))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.files.attached.retain(|it| it.id != id);
                    this.files.problem.clear();
                    cx.notify();
                }));
            let words = two_lines(file.name.clone(), note, cx);
            let chip = chip(cx).child(start).child(words).child(remove);
            chips.push(chip.into_any_element());
        }
        let mut parts = Vec::new();
        if !chips.is_empty() {
            let row = h_flex().flex_wrap().gap_2().pb_1().children(chips);
            parts.push(row.into_any_element());
        }
        if !self.files.problem.is_empty() {
            let line = div().text_xs().text_color(cx.theme().danger);
            let line = line.child(self.files.problem.clone());
            parts.push(line.into_any_element());
        }
        parts
    }

    /// Says why the files cannot go where the user is now.
    pub(crate) fn may_send_files(&mut self, cx: &mut Context<Self>) -> bool {
        let checked = match self.in_view() {
            Some(state) => {
                (self.files.attached.iter()).try_for_each(|it| state.check_file(&it.name, it.size))
            }
            None => return false,
        };
        checked.map_err(|why| self.complain(why, cx)).is_ok()
    }
}

const GONE: &str = "Not available any more";

fn named(what: &str, file: &Attachment) -> SharedString {
    format!("{what}-{}", hex(&file.content.id)).into()
}

fn two_lines(name: String, note: String, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .flex_1()
        .min_w_0()
        .child(div().truncate().text_sm().text_color(bright()).child(name))
        .child(div().truncate().text_xs().text_color(muted).child(note))
}

fn chip(cx: &App) -> Div {
    h_flex()
        .w(px(240.))
        .max_w_full()
        .pl_3()
        .pr_2()
        .py_1()
        .gap_2()
        .rounded(px(12.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().sidebar)
}

/// Shows it in whatever room there is. `img` would insist on its own
/// proportions, and grow out of rooms that are too low.
pub(crate) fn painted(image: Arc<RenderImage>, fit: ObjectFit) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |room, (), window, _| {
            let bounds = fit.get_bounds(room, image.size(0));
            // Only fails if there is no more memory for pictures.
            let _ = window.paint_image(room, bounds, Corners::default(), image, 0, false);
        },
    )
}
